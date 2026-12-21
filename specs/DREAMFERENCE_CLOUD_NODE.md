# A Ragon node in the customer's Google Cloud, managed by `ragon-admin cloud`

**Status:** proposed 2026-12-17 for review; nothing built, nothing created in any cloud account. Asked for by the owner on 2026-12-17: "write a spec to deploy and manage a Google-cloud based ragon node through ragon-admin. The node should be able to communicate and pair with other nodes." Every decision below carries a recommended default; the questions for the owner are collected in §11, each with its default. Whether the default model can be served on the trial's card is **not known** and is settled by the trial of §10.3 before any engine row starts. An independent security and consistency review on 2026-12-17 accepted it with fixes; its thirteen findings are folded in, and a second pass closed the gaps the fixes left (pairing with other owned nodes, the update channel, the service key's readers), and the reviewer's re-check (five more points) is folded in too.

**Builds on:**
- [RAGON_NODE](./DREAMFERENCE_RAGON_NODE.md): the node, its binds (§4), the forced-command pairing (§13.2), lanes, jobs and `node sync-model`.
- [RAGON_REMOTE_ACCESS](./DREAMFERENCE_RAGON_REMOTE_ACCESS.md): the NetBird overlay whose control plane runs on the primary, the untrusted relay box, the one-line join of a machine at another site (§4.5), the overlay tier and the identity proof under a pin (§16.4).
- [AUTH](./DREAMFERENCE_AUTH.md) §7 and §13: one primary keeps the accounts, every other node is a secondary with a service account.
- [RAGON_FLEET](./DREAMFERENCE_RAGON_FLEET.md) and `docs/dev/node.md`: `ragon-admin node provision <node> --role …` over the overlay name, `--model-source hf`.
- [RAGON_ADMIN_REST_API](./DREAMFERENCE_RAGON_ADMIN_REST_API.md) and [RAGON_ADMIN_UI](./DREAMFERENCE_RAGON_ADMIN_UI.md): every Admin function through the official API; the CLI is the one implementation.
- [RAGON_RTX_NODES](./DREAMFERENCE_RAGON_RTX_NODES.md): the Linux x64 CUDA engine build and the Google Cloud card class L-RTX-G (owner answers Q77 and Q122 of 2026-12-07).
- [RAGON_EGRESS](./DREAMFERENCE_RAGON_EGRESS.md) and `docs/dev/egress-audit.md`: the audit and its declared exceptions.
- [SECURITY_REVIEW](./DREAMFERENCE_SECURITY_REVIEW.md): a sandboxed command can read the user's home folder; the 3.0 hardening list.

Figures carry a tag: **[P]** published by the vendor, **[E]** an estimate or a price read from a public page on 2026-12-17 (prices change; `cloud plan` reads them live), **[M]** measured (none yet).

---

## 0. Decisions, stated first

1. **A cloud node is the customer's own machine in the customer's own cloud project.** Dreamference runs nothing, holds no credential, receives nothing and sees no bill. `ragon-admin cloud` on one of the customer's own nodes calls the provider's API with the customer's credential, and the machine it creates is a node like any other, managed like any other. "Ragon sends nothing" still holds: nothing goes to Dreamference; what the *provider* can see is stated plainly in §8.
2. **No public port, ever.** The machine has no inbound firewall rule at the provider and denies inbound on its public interface itself. The model server, the gate, SSH and every control socket are reached only over the NetBird overlay of REMOTE_ACCESS, as for a machine at another site (REMOTE_ACCESS §4.5). There is no "temporary" open port for setup.
3. **The managing node is the owned primary.** `ragon-admin cloud` runs on a node (a client has no `ragon-admin`, `docs/dev/cli.md`), and in the first version only on the primary: the overlay's control plane, its management token (REMOTE_ACCESS §2), the accounts and the one cost meter of §7.2 are there. The cloud node joins that overlay and pins that primary. **A cloud node is a secondary in the first version, never a primary** (§6.4, question CN3).
4. **An inference-only profile.** A cloud node serves the model through its gate and nothing else by default: no `ragon web` with threads, no forge, no messengers, no Google service, no sidecars, no jobs, no Night Shift tasks of its own. It is a lane and a model server. Each extra is an explicit per-node switch (§6.3, question CN4), because each one puts the customer's data on hardware someone else administers.
5. **Management uses what exists:** the one-line join of REMOTE_ACCESS §4.5 (delivered by the provider's metadata instead of a person, §4.4), then `ragon-admin node provision <overlay name> --role cloud-engine` (a new role, §4.4) and the forced-command pairing of NODE §13.2 over the overlay name. A cloud node runs no `ragon web`, so it serves no Admin API listener: Admin actions on it reach it over the forced-command pairing, which ADMIN_REST_API keeps as its transport where the target's API is absent (§2.4). Nothing in this spec adds a listening service.
6. **What replaces mDNS is the overlay name plus the primary's node list.** A cloud node is never browsed for: its name is `ragon-<node id>.netbird.selfhosted`, recorded as `overlay_name` in the pairing record, and the primary lists it to clients (§5.5).
7. **Cost is shown before anything is created, and stops do not depend on the managing node being up.** Every create prints a price and refuses without a monthly cap; the machine stops itself when idle and the provider stops it after a maximum run time, both without any cloud credential on the machine (§7).
8. **Provider-neutral shape, Google Cloud first.** The commands, the state and the tests talk to a small driver interface (§1.3); Google Cloud's Compute Engine is the first driver. A second provider is a new driver plus its row of §4.1, not a new command set.
9. **The engine and model on a cloud card are open.** The cheapest card that clears the default model's memory floor, one NVIDIA L4 (24 GB) on a G2 machine, is a different chip generation from the DGX Spark's and has no FP4 tensor cores **[P]**; the owner's earlier ruling names the RTX PRO 6000 of a G4 machine as the supported Google Cloud card (RTX_NODES §2, Q122). §10.3 is the trial that decides which card the product supports; until it reports, nothing in this spec assumes the default model runs on an L4.

---

## 1. Purpose and scope

### 1.1 Who wants a cloud node

| Who | What they want | Served in the first version |
|---|---|---|
| **Burst capacity beside owned hardware** | A second or third model server for a busy week, a night of Night Shift or a benchmark, stopped afterwards | **Yes**: the main case. A cloud node is a lane (NODE §12.3) and a model server clients may pick. |
| **A trial** | A prospective customer who owns one node tries a second without buying it; our own fleet trying a card before buying one | **Yes**, as above, with a small cap. |
| **A team without hardware yet** | Ragon before the first GB10 arrives | **Not in the first version.** It needs a primary, and a primary in the cloud puts the accounts, the signing key and the overlay's control plane on the provider's disk (§6.4). Default: the team waits for its first owned node; a cloud primary is a later phase on the owner's word (question CN3). |

### 1.2 What it is not

- Not a service Dreamference runs, hosts, brokers or bills. No Dreamference account, no shared project, no managed image registry of ours beyond the public release assets a node already downloads.
- Not an autoscaler or scheduler. One command creates one machine; nothing creates machines by itself (NODE §12.5's reasoning against orchestrators holds).
- Not a split model across machines (NODE §12.2 topology (b)).
- Not a public endpoint. Nobody reaches a cloud node except peers of the customer's own overlay.
- Not the relay box. REMOTE_ACCESS's box (relay and the 443 pass-through) is a prerequisite (§5.1); this spec neither creates nor manages it. It may sit in the same project.

### 1.3 The driver interface

`dreamference/cloud/` holds the commands, the state and one module per provider. The commands use only this interface:

| Method | Does | Never |
|---|---|---|
| `check()` | credential valid, project reachable, API enabled, the exact permissions of §3.2 present (asked of the provider, not tried), quota for the chosen card in the chosen region | changes anything |
| `offers(region)` | machine and card types, their memory, the card's generation, spot availability | |
| `quote(spec)` | price per hour running and per month stopped, for every billable item, from the provider's public price catalogue, with its date | |
| `create(spec, boot)` | the network, the firewall rules, the disks and the machine, each marked as this node's (§2.1); returns resource names | opens an inbound rule; attaches a cloud identity to the machine |
| `get(name)`, `list_owned()` | state and every resource marked as this node's | |
| `start`, `stop`, `set_type`, `set_scheduling` | as named; `set_type` only while stopped; `set_scheduling` sets the maximum run time (§7.2) | |
| `delete(name, keep_model_disk)` | every resource marked as that node's | deletes anything not marked as that node's |
| `host_keys(name)` | the machine's SSH host keys as the provider attests them (§4.4) | |
| `set_boot_data`, `clear_boot_data` | the first-boot script and the join key in the provider's instance data, and their removal | |
| `egress(name, open|closed)` | the outbound rule set of §5.4 | |

`FakeDriver` implements the same interface in memory for the suite (§9.1). A second provider (an AWS or Azure driver) implements the table and adds its row to §4.1 and §3.2; nothing else changes.

---

## 2. The commands

### 2.1 Common rules

- Every command runs on a node, as the node's user, through `ragon-admin cloud …`; it is the one implementation the Admin API and the Admin UI call (§2.4).
- **Idempotent.** Every command converges on the state it names. Resources are found by their marks, never by a remembered address. Machines and disks carry labels (`ragon-managed=true`, `ragon-cloud-node=<name>`, `ragon-manager=<first 8 hex of the managing node's id>`). Networks, subnets and firewall rules have no labels at Google Cloud **[P]**: they carry a deterministic name (`ragon-<manager8>-<name>`, with a suffix per rule) and the same three values as JSON in their description, and a rule or subnet also counts as the node's when it sits in the node's network. A `create` interrupted at any step is finished by running it again; a `destroy` interrupted is finished the same way.
- **A dry run for each** (`--dry-run`): reads only, then prints `would:` lines in order, each with its price effect. The Admin API takes `"dryRun": true` on every action.
- **Asks once, before the first change**, with what will change and what it costs; `--yes` for scripts. A command never asks for a cloud password: the credential is the one of §3.
- **Refuses rather than guesses.** Each command lists its refusals; a refusal changes nothing and exits 1 with one sentence.
- **State** lives in `~/.config/dreamference/cloud/nodes/<name>.json` (0600; folder 0700): the provider, project id, region and zone, resource names, the card, the caps, the quote it was created under, the node id once known. No credential, no address, no key.

### 2.2 The commands

| Command | Does | Asks | Prints | Refuses |
|---|---|---|---|---|
| `cloud check [--provider gcp] [--project P] [--region R] [--key-file <path> \| --adc]` | `check()` of §1.3; then REMOTE_ACCESS prerequisites (remote access set up on this node, the box answering, `remote status` clean) and this node's role (the primary; anything else is refused in the first version); then the APIs the project must have enabled: Compute Engine, Cloud Resource Manager (permission checks), IAM Credentials (impersonation route only) and Cloud Billing (the price catalogue) | nothing | one line per check, `ok` or the fix; for quota: the card's quota in the region and the console step that raises it | nothing; exit 1 when any check fails |
| `cloud plan <name> --card <type> [--region R] [--spot] [--disk-gb N] [--model-source hf|copy]` | everything `create` would do, and its price | nothing | the resources, the price per running hour, per stopped month, the month at the planned hours, the credit or cap it will be held against, and the quota verdict; a plan id valid 15 minutes | a card below the model's memory floor; a card the registry does not list for the cloud (§4.2); missing quota |
| `cloud create <name> --plan <plan id> --monthly-cap <amount> [--idle-stop 30m] [--max-run 8h] [--jobs] [--egress open]` | §4.4's sequence: network, rules, disks, machine, join, host-key pin, provision, pair, start the model server, verify | once, showing the plan's price | each step as it runs; at the end the status of §7.4 and how clients reach it (§5.5) | no `--monthly-cap`; a plan older than 15 minutes or whose live price moved more than 10 %; a name in use; a failed `check` |
| `cloud status [<name>]` | `get()` plus the node's own `ragon-admin status` over the pairing when running | nothing | per node: state, card, uptime this run, the billing line of §7.4, overlay connected or not, model serving or not | nothing |
| `cloud start <name>` | starts the machine, waits for the overlay and the gate, runs `server start` on it over the pairing | once, with the hourly price and the month so far against the cap | the billing line | the month's estimate at or over the cap; the cap's run-time left under one hour |
| `cloud stop <name> [--now]` | waits for running requests up to 2 minutes (`--now` does not), stops the model server, then the machine | nothing | what still bills while stopped (disks) | nothing (stopping is always allowed) |
| `cloud resize <name> --card <type>` | a new plan, stop, `set_type`, a new maximum run time (§7.2), start; across machine families where the provider forbids `set_type`: destroy and create keeping the model disk | once, with the old and new price | the plan's lines | as `plan`; a running machine without `--stop-first` |
| `cloud update <name>` | opens egress for the update window (§5.4), then sends the forced-command operation `self-update <version>` over the pairing (§6.1): the cloud node downloads that release's x86-64 assets, checks them against the release's signed checksums, installs binaries, wheel and gate as the node's user, and asks its root helper's new verb `os-security-update` for the distribution's security updates; closes egress, verifies | nothing (the node's own update rules apply) | the versions before and after | a stopped machine (start it first; the start's price is shown) |
| `cloud destroy <name> [--keep-model-disk]` | §7.5: stop, revoke the overlay peer, remove the pairing and the node's service account on the primary, delete every resource marked as the node's, then the leak check | once, typing the node's name | every resource deleted, then the leak check's verdict | nothing but a wrong typed name; a failed leak check exits 1 and names what is left |
| `cloud forget-credential [--project P]` | §3.4: deletes the key file through the root helper, or prints the provider CLI's revoke step; prints the console step that disables the service account | once | what was removed | nothing |
| `cloud pair <name> --with <owned node>` | §6.1: lets another owned node use the cloud node (a lane, `node status`) | nothing | the pairing made | a cloud node as `--with`; an owned node not paired with the primary |
| `cloud list` | every node in `~/.config/dreamference/cloud/nodes/`, and every resource in the project marked `ragon-managed` that has no state file here (an orphan) | nothing | one line per node and per orphan | nothing |

`ragon-admin node …` commands work on a cloud node unchanged once it is paired (`node status`, `node set`, `node stop`, `node sync-model`), because it is a paired node.

### 2.3 What `create` and `destroy` print at the end

```text
Cloud node burst-1 is serving.
  Machine: <machine type>, one <card> (<GB> GB), <region>; spot: no
  Overlay: ragon-<node id>.netbird.selfhosted (connected, relayed; egress locked, §5.4)
  Model: <model key>, context <n>, sessions <n>
  Billing now: machine running (about <price>/h), boot disk <n> GB, model disk <n> GB
  This month: about <amount> of <cap> cap; stops by itself after 30 min idle or 8 h running
  Use it: Night Shift and SWE-bench lanes see it; on a client, `ragon node list` shows it.
```

```text
Cloud node burst-1 is destroyed. Nothing of it is left billing in project <project id>:
  machine, boot disk, model disk, network, 2 firewall rules: deleted
  overlay peer revoked; pairing removed; service account ragon-node-<id8> removed on the primary
```

### 2.4 The same actions in the Admin API and the Admin UI

The Admin API's contract applies as written: the CLI is the one implementation, every action is a named, catalogue-generated action (`ragon-rs/web/policy.json`, `adminActions`), every change returns an operation receipt, an idempotency key makes a retry safe, and the target node runs its local `ragon-admin`. The cloud actions are actions **of the managing node** (the primary, which holds the credential), not of the cloud node, because before `create` there is no target node to address. Every change runs in its own fresh process, never in the warm read-only worker:

| Route under `/api/admin/v1/nodes/{managingNodeId}/` | CLI | Risk | Key scope |
|---|---|---|---|
| `GET cloud-nodes`, `GET cloud-nodes/{name}` | `cloud list`, `cloud status` | read | read |
| `POST cloud-nodes:check` | `cloud check` | read | read |
| `POST cloud-nodes:plan` | `cloud plan` | operate: changes nothing at the provider, but stores a plan (at most 20 kept, 15 minutes each), so it runs as a change, not in the read worker | operate |
| `POST cloud-nodes/{name}:stop`, `:update` | as named | operate | operate |
| `POST cloud-nodes/{name}:start` | `cloud start` | risky: spends money; the existing second step (`Admin-Step-Up`) and a `confirm` naming action, node and target, with the price shown | operate, with the step-up |
| `POST cloud-nodes:create`, `POST cloud-nodes/{name}:resize` | as named | risky: spends money | **interactive only** by default (question CN12): the second step, and a `confirm` that carries the plan id, so the price confirmed is the price shown |
| `POST cloud-nodes/{name}:destroy` | `cloud destroy` | danger | **interactive only**: the second step, the node's name typed as the target confirmation |
| `POST cloud-nodes/{name}:pair` | `cloud pair` | operate | operate |
| none | `cloud check --key-file`, `cloud check --adc`, `cloud forget-credential` | credential handling | **CLI only, by design**, declared as such in the catalogue (a key file never crosses the Admin API) |

- Every action takes `dryRun`; the receipt's log carries the `would:` lines.
- Once a cloud node is paired it is a member: its own resources (`models`, status) are addressed at `/api/admin/v1/nodes/{cloudNodeId}/…` like any node's. The primary carries them to the cloud node over the forced-command SSH pairing, because the cloud node runs no `ragon web` and so has no Admin API listener: ADMIN_REST_API's fallback row ("target endpoint unavailable … SSH may carry the same registered operation to the target-local runner") applies permanently to a cloud node, with its equal checks of target, grant, confirmation, audit and deduplication, and the receipt names the transport. The overlay carries it. An overlay-only Admin listener on the cloud node is a later option, not this version.
- **The Admin UI** gains a *Cloud* section on the Nodes page of the managing node: the list with the billing line of §7.4 per node, *Check*, *Plan* (a form for card, region, spot, disk, caps; the result shows every price line), *Create* behind the plan's confirmation, *Start*, *Stop*, *Update*, *Destroy* behind the typed name. An orphan from `cloud list` is shown in red with its *Destroy*. The Ask box may explain a plan's lines; it cannot create, resize or destroy (ADMIN_REST_API: the assistant submits only approved proposals through the ordinary operation).

---

## 3. Credentials and identity

### 3.1 How `ragon-admin` gets permission

**Recommended default (question CN2): one least-privilege service account, its credential root-owned on the primary behind the root helper, short-lived tokens in memory only.**

1. The customer creates, in the console or with the provider's CLI, one service account for Ragon in the one project (for example `ragon-cloud@<project>.iam.gserviceaccount.com`) and grants it the custom role of §3.2 **on that project only**. `cloud check` prints these steps as commands to copy.
2. **The key-file route (default).** The customer creates a key for that service account and runs `ragon-admin cloud check --key-file <path>` on the primary: the key is moved (not copied) into place, root-owned (§3.3), and the original is deleted. The owner's own fleet uses this route (owner ruling of 2026-12-09: a key the owner creates, compute rights in one project only, placed by the owner).
3. **The impersonation route**, for organisations that forbid key creation by policy (Google's secure-by-default organisation policy `iam.disableServiceAccountKeyCreation` **[P]**): the customer grants their own user `roles/iam.serviceAccountTokenCreator` **on that service account only**, signs in once with the provider's CLI (`gcloud auth application-default login`), and runs `cloud check --adc`: the CLI's refresh credential is moved into the same root-owned place and the copy under the home folder is deleted. The helper then mints tokens of the service account by impersonation and nothing else; the user's own wider rights are never used for a cloud call.
4. Either way `ragon-admin cloud` asks the helper for a one-hour access token of the service account, holds it in memory for one command, and uses nothing else. Ragon never sees a password.

Why the key file is the default rather than impersonation: at rest, a key of one narrow service account is worth less to a thief than a user's refresh credential, which carries all of that user's rights in every project; both sit behind the helper, so the narrower one is the default.

### 3.2 Least privilege: the exact permissions

One custom role, `ragonCloudNode`, on the one project. `cloud check` asks the provider which of these the credential holds (`testIamPermissions`) and names any missing one. It cannot list roles that way, so it also asks for a few sentinel permissions the role must **not** have (`iam.roles.list`, `resourcemanager.projects.setIamPolicy`, `compute.projects.setCommonInstanceMetadata`, `compute.instances.setServiceAccount`); holding any of them is a warning that the service account has more than it needs.

| Area | Permissions |
|---|---|
| Machines | `compute.instances.create`, `.delete`, `.get`, `.list`, `.start`, `.stop`, `.setMachineType`, `.setMetadata`, `.setLabels`, `.setScheduling`, `.getGuestAttributes`, `.getSerialPortOutput` |
| Disks | `compute.disks.create`, `.delete`, `.get`, `.list`, `.use`, `.setLabels`, `.resize` |
| Network | `compute.networks.create`, `.delete`, `.get`, `.list`, `.use`, `.updatePolicy`; `compute.subnetworks.create`, `.delete`, `.get`, `.list`, `.use`, `.useExternalIp`; `compute.firewalls.create`, `.delete`, `.get`, `.list`, `.update`; `compute.addresses.list` (the leak check) |
| Reading what exists | `compute.zones.list`, `compute.regions.get`, `compute.machineTypes.list`, `compute.acceleratorTypes.list`, `compute.projects.get` (quota), `compute.zoneOperations.get`, `compute.regionOperations.get`, `compute.globalOperations.get`, `serviceusage.services.get` |
| Images | `compute.images.useReadOnly` on the public image project (granted to every authenticated caller by the provider) |

**Not granted, deliberately:** anything in IAM (`iam.*`, `resourcemanager.projects.setIamPolicy`), billing (`billing.*`; the price catalogue is public and needs none), service accounts (`iam.serviceAccounts.actAs`: the machine gets no cloud identity, §4.3), storage, KMS, snapshots, images (create), static addresses, routes, Cloud NAT, machine reset. The list is verified by the trial (T1, §10.3) with the provider's policy troubleshooter before it is written into code; a permission found missing there is added in the trial's report, never widened to a predefined role.

### 3.3 Where anything is kept, and who can read it

- **Never in the repository, never in a log, never on a command line, never under the home folder.** The suite fails any test that writes a credential-shaped file under the repository or the test's home.
- **Both routes:** the credential is installed root-owned, `0600`, in `/etc/dreamference/cloud/<project>.json`, in a root-owned `0700` folder. Two new verbs of the node's root helper (`ragon-node-root`, `docs/dev/node.md`) are the only readers: `cloud-token <project>` mints a one-hour access token **of the one service account recorded beside the credential** and prints the token alone; `cloud-forget <project>` deletes the credential. `ragon-admin host setup` installs the helper and its one-rule sudoers drop-in on the primary when the owner first runs `cloud check` (asking for the password once, as `host setup` does), because the helper exists today only on nodes provisioned with `--role`.
- **Why not the home folder:** a command an agent runs in the sandbox can read the home folder and, at `/airgapped off`, has the network (SECURITY_REVIEW; REMOTE_ACCESS §1 states the same for the overlay's token). The sandbox runs with `no_new_privs`, so it cannot call `sudo` and cannot reach the helper. An agent running with full access could, which is the same exposure every node secret has and is named in §8.3. An access token lives one hour and only in `ragon-admin`'s memory.
- **Nothing cloud-related is on the cloud machine**: no key, no token, no attached service account (§4.3).

### 3.4 Revocation

- `cloud forget-credential` deletes the credential through the helper (`cloud-forget`), whichever route stored it, and prints the console step that disables the service account (and, for a key, deletes the key at the provider), which revokes every token at once.
- Removing the `serviceAccountTokenCreator` grant or deleting the service account stops `ragon-admin cloud` from doing anything further; running cloud nodes keep running and still stop themselves (§7.2), because their stops need no credential.
- A cloud node's own credentials inside Ragon (its overlay peer, its pairing key, its service account on the primary) are revoked by `cloud destroy`, or one by one with `remote revoke`, `node remove` and `node user remove` as for any node.

---

## 4. The machine

### 4.1 Machine and card types, and the memory floor

The registry holds a **cloud platform list**: per provider, each machine type Ragon supports, its card, the card's memory, the model entry and recipe it serves, and the minimum driver. `cloud plan` refuses anything not on it (RTX_NODES R4: nothing is half-served). The first list for Google Cloud, before the trial:

| Machine | Card | Card memory | Generation, FP4 | Price, on demand | Status |
|---|---|---|---|---|---|
| `g2-standard-8` | 1 × NVIDIA L4 | 24 GB GDDR6 **[P]** | Ada Lovelace, compute capability 8.9; FP8 yes, **no FP4 tensor cores [P]** | about 0.85 USD/h, spot about 0.23 to 0.60 USD/h by region **[E]** | **Trial only.** Clears the default model's memory floor of about 19 to 20 GB with little room left (§4.2). Whether any engine Ragon ships serves the default model's NVFP4 weights on it is unproven (§10.3). |
| `g4-standard-48` | 1 × NVIDIA RTX PRO 6000 (Blackwell) | 96 GB GDDR7 **[P]** | compute capability 12.0, FP4 yes **[P]** | about 4.50 USD/h, spot about 0.86 to 2.34 USD/h by region **[E]** | **The owner's ruled cloud card** (RTX_NODES L-RTX-G, Q77, Q122): the DGX Spark's default model through `ragon-serve`'s Linux x64 `sm_120a` build. Depends on that build (RTX_NODES §3.3). |
| Others (A100, H100, L40S, …) | | | no FP4 tensor cores, or far more expensive | | Not listed. Added only through the trial's evidence and an owner ruling. |

With the 100 USD credit: about 115 running hours on the L4 or about 22 on the G4 at on-demand prices **[E]**; disks bill on top (§7.1).

### 4.2 The memory arithmetic on a 24 GB card, to be replaced by measurement

| Item | Size |
|---|---|
| Card | 24 GB **[P]**, of which about 22.5 GB usable after the driver's reserve **[E]** |
| Weights of the default model | about 19 to 20 GB (the registry's floor) **[E]** |
| Drafter | about 1 to 2 GB **[E]** (RTX_NODES §5.1) |
| Workspaces, graphs | about 2 GB **[E]** |
| Left for the KV cache | **about 0 to 1 GB [E]** |

So even if the weights run, the default recipe with its drafter leaves almost nothing for context on an L4; without the drafter, a few GB. The trial measures this (T4) and the spec does not promise a context on an L4. The registry gets a context and a session count for a cloud card only from a measurement (RTX_NODES M3).

### 4.3 Image, drivers and what runs on the machine

- **The image:** the provider's public Ubuntu 24.04 LTS image for x86-64 (the Linux RTX test distribution, RTX_NODES Q100), pinned by image name in the registry and refreshed by `cloud update`. No image of ours.
- **The first boot** (§4.4) installs, as root, from pinned sources each checked by SHA-256 or the distribution's signatures: the distribution's NVIDIA driver at the registry's minimum (RTX_NODES H2), Docker and NVIDIA's container toolkit, NetBird's client (REMOTE_ACCESS's pinned archive), and Ragon's x86-64 release assets of the version the primary runs, installed by `node provision --role cloud-engine` (§4.4). The node then runs exactly as a Linux RTX node (RTX_NODES §3.3, §7.2).
- **No cloud identity on the machine:** created with no service account and no API scopes, so nothing on it can call the provider's API. A compromised cloud node cannot create, read or delete anything in the project.
- **Provider agents, kept to the minimum:** instance metadata `enable-osconfig=FALSE` (no inventory reporting), `serial-port-enable=FALSE` (no interactive serial console), `block-project-ssh-keys=TRUE` and `enable-oslogin=FALSE` (no account the project's admins push in), `enable-guest-attributes=TRUE` (for the host keys, §4.4). The provider's guest agent stays: it runs the first-boot script and shutdown, and publishes the host keys. No monitoring or logging agent is installed.
- **Boot without anyone signed in:** the node's account (`ragon`) has lingering on; the model gate, the engine and NetBird's client are services that start at boot, as on a GB10 node (RTX_NODES §0.2). After a stop and start the machine gets a new public address and nothing cares: NetBird reconnects, clients use the overlay name.

### 4.4 Creating it: the sequence, and how the first contact is trusted

1. **Network and rules** (§5.2), marked as the node's.
2. **The join key.** On the primary (the overlay's control plane), `create` mints a one-line join of REMOTE_ACCESS §4.5 with a one-use, non-ephemeral key valid **30 minutes**, bound to the NetBird group `ragon-cloud` only (the key's auto-group, §5.6), and the peer name `ragon-cloud-<name>` (renamed to `ragon-<node id>` at provisioning, as for any node).
3. **The machine** is created with two pieces of instance data: the first-boot script (public: no secret in it) and the join line under its own key. The first-boot script, in this order: (a) the account `ragon` with **the managing node's public key** in `authorized_keys`, the sshd drop-in that allows keys only (`00-ragon-key-only.conf`), the host firewall with the `DOCKER-USER` rule made persistent (§5.2), and `apt-daily` and `unattended-upgrades` timers disabled (updates come only through `cloud update`, §6.1); (b) NetBird's client from the pinned archive and the join line with `--setup-key-file`; (c) the rest of §4.3 (driver, Docker, the toolkit) and a readiness marker; (d) a marker so it never runs again. The machine is thus protected before it is on the overlay, and the key is spent within the first minute or two of boot, not after a driver install. `create` waits for the readiness marker (read over SSH) before step 6.
4. **The join key's exposure, stated:** instance data is readable by anything on the machine (until removed) and by anyone with `compute.instances.get` in the project, and it stays in the provider's records of the instance. The key is one use, spent within minutes, and dead after 30 minutes whether spent or not; a peer that spent it lands in `ragon-cloud`, which reaches almost nothing (§5.6). As soon as the peer shows connected, `create` clears the instance data (`clear_boot_data`): it deletes the join key, and **overwrites** `startup-script`, `shutdown-script`, `startup-script-url` and `user-data` with a script that does nothing, because a machine with no instance-level startup script would run a **project-wide** one on its next boot **[P]**. If the peer does not connect within 30 minutes, `create` stops, revokes the key, and reports; a re-run mints a new one.
5. **The host key, without trust on first use.** The provider's guest agent publishes the machine's SSH host keys as guest attributes; `create` polls them through the provider's authenticated API (`host_keys`) until they appear, and pins them in the pairing's known-hosts under a temporary alias `ragon-cloud-<name>`, then sets `enable-guest-attributes=FALSE`. The first SSH goes to the peer's overlay name with that alias. A host key that differs from the attested one ends `create` **and revokes the peer at once** (`remote revoke`), so a machine that answered in its place is not left on the overlay. When provisioning has made the node id, the known-hosts entry is re-keyed to `HostKeyAlias=ragon-node-<id>` as for every paired node (NODE §18.6).
6. **No password exists, and no general `sudo` is left.** The first-boot script, running as root, does every root step itself, including the swap file, the `host setup` values (§4.6), and the root helper with its one-rule sudoers drop-in that `node provision --role` installs (FLEET's `--role` exception, `docs/dev/node.md` step 4). Then `node provision <overlay name> --user ragon --role cloud-engine`, a new role beside `night` and `engine`, runs from the primary. **What the new role changes** from the GB10 roles: no `/etc/dgx-release` check (the platform is the cloud card's registry entry instead); the release's **x86-64** assets, downloaded on the cloud node during the egress window (§5.4), never the primary's own (arm64) bundle; no password step (already done); no `node enable`, no SearXNG, no forge, no `cmake` or `nvcc`, no Night Shift directories; and steps 7 and 8 run inside the role, over the managing node's login. **Only at the very end**, once `server start` has passed and a call through the forced-command pairing (`status`) works, the managing node's unrestricted key is **removed** from `authorized_keys`, so the only key left is the restricted pairing key. A re-run of `create` first asks the pairing for `status` and skips what is done. No `NOPASSWD` rule beyond the helper's is ever written (FLEET decision 3).
7. **Pairing and accounts:** the forced-command pairing of NODE §13.2 (the key restricted to `ragon-admin node serve-job`); `node primary <primary id> --via <primary's overlay name>` on the cloud node, pinning the primary's gate CA over the pairing (there is no advertisement to find the primary by, AUTH §7); `[node] auth_enforce = true` on the cloud node from its first release (§6.4). The secondary's service account of AUTH §13 (`ragon-node-<id8>`, role user) is created **by the primary itself, locally, during `create`**, not by a request from the cloud node, and its key is placed over the pairing (0600 in the node's state folder): `server start`'s canary, the readiness table's checks and the egress audit on the cloud node use it under `auth_enforce = true`, and it lets the primary's limiter count each client behind the cloud node separately (ENTERPRISE_AUTH §6.1 trusts a forwarded client address only with a live service key; without one the whole node would be one source, and one user's wrong passwords would throttle everyone on it). Because a compromised cloud node could invent forwarded addresses, the primary accepts one from a `ragon-cloud` peer only when it is the overlay address of an enrolled client, and adds an aggregate cap per cloud peer and per target account or code (§5.6 point 4). The key can do nothing a user-role account cannot, and the overlay policy keeps it away from every owned node's inference (§5.6); `destroy` removes it.
8. **Model** (§4.5), `server start` through the gate's checks (the canary and the tool call), the removal of the unrestricted key (step 6), egress closed (§5.4), then the billing line.

### 4.5 Disks and the model

- **Two disks:** a boot disk of 50 GB (the system, Ragon, a 16 GB swap file) and a separate **model disk** of 160 GB by default (`--disk-gb`), mounted by its UUID, holding the hub cache (`HF_HOME`) and Docker's data root (the engine images). The default model is about 22.4 GiB with its drafter and embedding model and an engine image can be tens of GB (`docs/dev/remote-access.md`, `docs/dev/node.md`); `plan` reads the sizes from the registry for the chosen recipe and refuses a disk with less than 20 GB to spare. `cloud destroy --keep-model-disk` keeps the model disk for the next `create`, which then skips the download.
- **Where the model comes from** (question CN10):
  - **Default: from Hugging Face at the pinned revision, checked against the managing node** (`--model-source hf`, `docs/dev/node.md`: the cloud node downloads the public weights at the commit the managing node's cache holds, hashes every file, the managing node compares each with its own, and only a missing or differing file is sent over the overlay). Fast and free inbound at the provider. **Air-gap consequence:** the cloud node contacts Hugging Face, the container registry and the Ubuntu and NVIDIA archives during provisioning and updates. These are the cloud node's declared exceptions (§5.4); the managing node and its agents contact none of them.
  - **`--model-source copy`:** the managing node sends the folder over the overlay (`node sync-model`), about 22.4 GiB for the default model (`docs/dev/remote-access.md`). Time is the managing site's upload speed; a relayed path sends every byte through the relay box. This is the route for a customer whose policy forbids the cloud node any download; the engine images and the distribution's packages still come from their registries unless the customer mirrors them (out of scope).
- **Nothing else is kept on a cloud node's disks by default**: no chat history (a client's sessions live on the client), no repositories (no jobs), no forge, no messenger state. The gate's and the engine's logs carry no prompt text (a test row, §9.1).

### 4.6 Host safety on a cloud machine

- **What applies:** `check_host_safety()` before a load and the PSI watchdog during it, as on a Linux RTX node (RTX_NODES §3.3, D3): the card's memory is bounded by the engine's own budget (E3), the host's by the memory-capped scope. `host setup`'s values (a swap file, the `sysctl` values, `earlyoom`) are applied by the first boot as root; a provider image ships without swap, so the first boot makes a 16 GB swap file on the boot disk (a discrete card's host needs far less than a GB10's 64 GB, RTX_NODES D3; the size is the registry's for the platform and confirmed by measurement).
- **What does not:** the unified-memory freeze of a GB10 (a discrete card), Wi-Fi power saving (`WifiPowerSave` is skipped: no Wi-Fi), smart plugs (`node power-cycle` on a cloud node runs `cloud stop --now` then `cloud start`, not a plug; question CN13).
- **A hung cloud node** is recovered by `cloud stop --now` and `cloud start`: the provider can always stop a machine that no longer answers, which an owned node cannot do without a plug.

### 4.7 Spot machines and interruptions

- **Default: on demand** (question CN8). `--spot` is allowed and recommended only for a node used as a lane.
- **An interruption** (the provider reclaims the machine with about 30 seconds' notice **[P]**) is configured to **stop**, not delete, so the disks and the node's identity survive. The shutdown script stops admission at the gate and lets in-flight requests fail fast with `503` and `Retry-After`. What the user sees: an interactive session on that node ends with "the node stopped answering" (as when a LAN node is switched off); a Night Shift or SWE-bench task on that lane is retried on another lane as for a lost lane. Nothing restarts the machine by itself; `cloud status` says "stopped by the provider (spot)" and `cloud start` brings it back when capacity exists.

---

## 5. Network and reachability

### 5.1 Prerequisite: remote access on the primary

A cloud node joins the overlay of REMOTE_ACCESS: the control plane on the primary, the relay and pass-through on the customer's box, under the customer's DNS name. `cloud check` refuses until `ragon-admin remote status` is clean on the primary. The relay box may be a small machine in the same project; it stays REMOTE_ACCESS's, set up by `remote setup`.

### 5.2 Firewalls created and removed with the node

- **Never the project's `default` network.** It carries rules that admit SSH, RDP and ICMP from anywhere **[P]**. `create` makes a network of its own per cloud node (`ragon-<manager8>-<name>`), one subnet, both marked as the node's (§2.1).
- **Provider firewall:** **no ingress rule at all** (the provider's implied rule denies all inbound); egress as in §5.4. `create` refuses to proceed if any ingress rule other than its own deny rule exists on that network, and `status` re-checks it every time ("an inbound rule appeared on ragon-<name>: <rule>; remove it or run `cloud destroy`").
- **Host firewall (the second layer):** `ufw` on the machine denies all inbound on the public interface and allows inbound only on NetBird's interface, where the gate and sshd listen. **`ufw` alone is not enough:** a port Docker publishes (the gate's `0.0.0.0:8000`) is forwarded by Docker's own NAT rules before `ufw`'s input rules see it **[P]**. So the first boot also writes the drop rule into Docker's `DOCKER-USER` chain, IPv4 and IPv6, **persistently** (in `ufw`'s `after.rules` and `after6.rules`, so it is back after every stop and start): anything arriving on an interface other than NetBird's and loopback for a published port is dropped. This changes NODE §4's binds for this profile, and `node enable` (the mDNS advertisement) is never run on a cloud node (there is no LAN to advertise on). It is a row in §12, and the gate row G3 tests it from inside the provider's network, where the provider's firewall does not stand in front.
- **Public address:** one ephemeral external address, needed for egress only (the overlay and downloads). It accepts no inbound connection at either layer. The alternative, no public address with the provider's NAT gateway, costs more per hour and per byte **[E]** and adds permissions; it is the option for a customer whose policy forbids public addresses (question CN5).

### 5.3 What stands in for mDNS

| On a LAN | For a cloud node |
|---|---|
| A browse finds `_ragon-node._tcp` | Nothing is browsed. The node's name is its overlay name `ragon-<node id>.netbird.selfhosted`, carrying its id, resolved by NetBird's DNS only while NetBird reports management connected (REMOTE_ACCESS §5). |
| The pairing record has no address; a browse resolves the id at each use | The pairing record holds `overlay_name`, written by `node provision`; every connection (lanes, `node run`, `sync-model`, Night Shift, the Admin API's node-to-node calls) resolves that name and never browses (`docs/dev/remote-access.md`, "Night and benchmark tooling by overlay name"). |
| The advert's TXT names the model, state and `auth=primary` | The primary's node list (§5.5) and the node's own `/v1/models` and `/ragon/v1/info` over the overlay, under the pin. |
| A client meets a new node by browsing and asks the user | A client learns a cloud node only from the primary's list or by `ragon node use <overlay name>` typed by the user (REMOTE_ACCESS §5); never from NetBird's peer list by itself. |

### 5.4 Egress the node needs, and the audit's view of it

**Recommended default (question CN5): egress open only while provisioning and updating, then locked.**

| Window | Allowed out | Why |
|---|---|---|
| Provisioning and `cloud update` | everything (the provider's default egress rule) | the Ubuntu and NVIDIA archives, Docker's and NVIDIA's repositories, the container registry for the engine image, GitHub releases for Ragon, NetBird's release archive, Hugging Face for the model |
| In service (the rest of the time) | the addresses, IPv4 and IPv6, that the control plane's name and the relay's name (REMOTE_ACCESS §15.5: they may differ) resolve to, on 443/TCP, 33080/TCP+UDP and 3478/UDP; the provider's metadata server, which also answers the machine's DNS and time **[P]** (the provider's network always allows it; the host firewall allows it explicitly) | the overlay only: the control plane through the box, the relay, STUN. Peer-to-peer WireGuard to a client's own public address is not allowed, so traffic between a client and the cloud node is relayed through the box; the secondary's forwarded sign-in calls to the primary ride the same relayed tunnel |

- `--egress open` keeps the default egress rule for a node whose owner prefers peer-to-peer paths (lower latency, no load on the box) over a closed node; `cloud status` then says "egress: open".
- `cloud update` opens egress, runs, and closes it again; a failure closes it too. The window is logged with its start and end.
- **The box can move.** A replaced box (REMOTE_ACCESS §3: `remote setup` on another box under the same name) has new addresses. The egress rule is rewritten from the two names at every `cloud start` (before the machine boots) and `cloud update`, and `remote setup` on the primary rewrites it for every cloud node. `cloud status` only reads: it reports a stale rule ("egress rule names old box addresses; `cloud start` or `cloud update` rewrites it").
- **The egress audit:** on the cloud node, `ragon-admin audit egress` runs as on any node: the agent's traced session still reaches loopback only. The report gains the cloud node's declared exceptions in the SIGNAL §10 pattern, one line each: "Cloud node: NetBird reaches the relay box and the overlay's peers", "Cloud node: the provider's metadata server (guest agent)", and while the window is open, "Cloud node: update window open (archives, registries, Hugging Face)". On the managing node a new declared exception: "Cloud management: `ragon-admin cloud` reaches the provider's API (`compute.googleapis.com`, `cloudresourcemanager.googleapis.com`, `iamcredentials.googleapis.com` on the impersonation route, `cloudbilling.googleapis.com` for the public price catalogue, and the token endpoint `oauth2.googleapis.com`) when a cloud command runs"; it never runs inside a traced session and never from an agent.
- **No telemetry**, on either side. The provider's own billing and audit logs exist in the customer's project (§8.2).

### 5.5 How clients find the cloud node

- **Lanes:** Night Shift and SWE-bench on any owned node use a paired cloud node as a lane like any paired node (`[night|swe_bench] nodes`, NODE §12.3); nothing changes for them.
- **Interactive clients:** `ragon node use ragon-<node id>.netbird.selfhosted` on a client already enrolled in the overlay. The client needs the cloud node's gate CA pinned (REMOTE_ACCESS §16.4.1): it comes from the primary, which received it over the pairing at provisioning and serves it in its node list (below) under the primary's own pinned TLS. That makes **the pinned primary's node list a new pin source**, an addition to REMOTE_ACCESS §16.4.2 listed in §12. A client without a pin is refused (REMOTE_ACCESS §16.4.1), exactly as for any overlay host.
- **The directory (a row of §12):** the primary's `GET /ragon/v1/nodes` (AUTH §7, already proxied by every secondary) gains, for nodes it paired over the overlay and only for a signed-in caller, the overlay name, the node id, **the gate CA certificate in full** (the launcher passes it to Codex as `CODEX_CA_CERTIFICATE`), the model and the state. `ragon node list` shows those nodes under "on the VPN" and `ragon node use <name>` adopts one with the pin taken from that list. The least-loaded choice of NODE §6 (owner Q108) never picks a cloud node by itself: a cloud node is used by a client only when chosen.

### 5.6 The overlay's access policy for cloud peers

REMOTE_ACCESS §10 keeps NetBird's default policy (every peer may reach every peer) and calls "clients to node only" a later refinement. NetBird's default policy admits the group *All*, and every peer is in *All*, the cloud node included **[P]**: a group of its own does not confine it while that policy exists. With a cloud node in the overlay, a machine on someone else's hardware would reach every owned node's and every client's ports. **This is the hardening item this feature needs before 3.0 (question CN6).** Recommended default, applied on the primary's control plane when the first cloud node is created:

1. **Groups.** NetBird's policies name groups, not peers. Every existing peer is put in one of three groups: `ragon-primary` (the primary alone), `ragon-owned-nodes` (the other owned nodes) and `ragon-owned-clients` (enrolled laptops, desktops, phones); join keys minted from then on carry the matching auto-group (`remote code` asks which kind when it cannot tell), and a cloud node's carries `ragon-cloud` only (§4.4).
2. **The default policy is replaced**: *All ↔ All* is disabled and policies among the three owned groups (all ports, both ways) take its place, so nothing changes between owned peers.
3. **Cloud policies:** `ragon-primary` and `ragon-owned-nodes → ragon-cloud` on the gate's port and sshd (management, pairing, lanes); `ragon-owned-clients → ragon-cloud` on the gate's port only; `ragon-cloud → ragon-primary` on the gate's port only (the secondary's forwarded sign-in routes, AUTH §7). Nothing else from `ragon-cloud`; no `ragon-cloud ↔ ragon-cloud`.
4. **The primary's gate narrows what a cloud peer may ask.** A request arriving from an overlay address of a `ragon-cloud` peer is answered only on the routes a secondary forwards and the token check (`/oauth/*`, the device routes, `/.well-known/*`, `/ragon/v1/users/me`, `/ragon/v1/info`, and `GET /ragon/v1/nodes` with a signed-in bearer for the directory of §5.5); inference, node registration (`POST /ragon/v1/nodes`: the primary registers a cloud node's service account itself, §4.4 step 7) and everything else are refused with `403`. Those routes are rate limited by the enterprise hardening already in 0.9.11 (ENTERPRISE_AUTH §6.1), plus an aggregate cap per cloud peer and per target account or code; a forwarded client address from a cloud peer counts only when it is an enrolled client's overlay address. **How the gate knows a cloud peer:** `cloud create`, `start` and `destroy` write the cloud peers' overlay addresses (read from the primary's own management) into the gate's configuration and reload it; the gate must see the overlay source address unchanged, and where a container's port proxy would hide it, the primary's host firewall admits `ragon-cloud` sources to the gate's port and nothing else and the gate refuses to start the rule set rather than run without it (fail closed).

`remote status` lists the groups and policies and flags a peer in no group. `cloud destroy` of the last cloud node removes the cloud policies and the gate rule; the three owned groups and their policies stay. Order matters: the owned groups' policies are created and checked (an owned client still reaches the primary) before *All ↔ All* is disabled, and a failure re-enables it.

---

## 6. Pairing and node to node

### 6.1 Pairing without a LAN

NODE §13.2's pairing is used unchanged except for two points, both already in the overlay path: the node is reached by its overlay name, not a browse; and the host key is pinned from the provider's attestation (§4.4), not from a first login with a password. REMOTE_ACCESS decision 4 ("enrolment happens on the trusted LAN, or not at all") was already widened by its §4.5 for a machine at another site; a cloud node uses §4.5 with the instance data as the channel instead of an end-to-end encrypted message to the owner, and §4.4 states that channel's exposure. REMOTE_ACCESS's non-goal "no node-to-node jobs over the overlay" (§10) was overtaken in practice by provisioning, lanes and Night Shift over `overlay_name`; this spec relies on that path for pairing and lanes only, and keeps jobs off by default (§6.3).

**The primary's key, and two new operations.** The primary's pairing key on a cloud node runs the forced command with a dedicated flag, `serve-job --primary`, in its `authorized_keys` line; no operation ever writes that flag, so no other key can gain it (it is not the `--key <tag>` label, NODE §15.3, which `authorize-peer` does write). The forced command accepts two operations from that key alone, refusing them from any other:
- `authorize-peer <public key> <node id>`: adds another owned node's pairing key as one `restrict,command="… serve-job --key <node id>"` line; the key must be a single `ssh-ed25519 <base64>` token (no options, no spaces beyond that, no newline) and the node id lowercase hex of the node-id length, or the call is refused. `cloud destroy` and `node remove` drop it.
- `self-update <version>`: the update of §2.2. The version must be a release version **equal to or newer than** the installed one (no downgrade). The node downloads that release's x86-64 assets, refuses any file whose checksum is not in the release's signed list, installs the wheel with its dependencies from the release's signed, hash-pinned set only (never a plain index lookup), pulls the engine image the new recipe pins by digest and restarts the gate and engine (`server start`) **before** the primary closes egress, then calls the root helper's new verb `os-security-update`: no arguments, a clean environment, the distribution's security updates only, and a reboot when the system asks for one or an NVIDIA package changed, after which `cloud update` verifies again. This is how a cloud node is updated after `create` removed the managing node's unrestricted key (§4.4 step 6): there is no shell login to a cloud node at all.

This is a narrow, early piece of NODE §15.3's option 2 (an owner key besides client keys), limited to cloud nodes. `self-update` **reverses FLEET §8.3** ("adds no operation that installs anything through" the pairing key) for cloud nodes only; the alternative is to keep an unrestricted login key of the primary's on every cloud node. Question CN15.

**Other owned nodes.** NODE §13.2's `node add` needs a password typed once; a cloud node has none. `ragon-admin cloud pair <name> --with <owned node>` on the primary instead: the primary asks the owned node for a new pairing public key, sends `authorize-peer` to the cloud node, and gives the owned node the pairing record (node id, overlay name, and the host key the primary pinned from the provider's attestation). On the owned node this takes three new forced-command operations, `pair-key`, `pair-install` and `pair-remove`, accepted only from a key carrying `--primary` there too (the primary's pairing key on each owned node is re-marked once, by `node add --primary` run on the primary), so no other paired machine can write an owned node's pairing records or host-key pins. The owned node then uses the cloud node as a lane like any paired node, and reaches it under the `ragon-owned-nodes → ragon-cloud` policy (§5.6). **Cloud to cloud: never.** A cloud node is not given another cloud node's key, `cloud pair` refuses a cloud node as `--with`, and the overlay policy has no `ragon-cloud ↔ ragon-cloud` rule.

### 6.2 Model sync

`node sync-model <cloud node> <model>` works over the pairing as for any node; §4.5 says when it is used. A sync from the cloud node to an owned node is refused by default: models flow into the cloud node, not out of it.

### 6.3 Jobs and Night Shift targets on a cloud node

| Use | Default | Why |
|---|---|---|
| A lane (model server for Night Shift and SWE-bench running elsewhere) | **on** | prompts in flight only; the main case |
| `/night add --on <cloud node>`, `node run <cloud node> -- …` (code and tasks run on the cloud node) | **off**, switch `[node] jobs = true` on the cloud node at `create --jobs` | the customer's repositories and the task's output would be written to a disk the provider administers |
| `ragon web` with threads, the forge, messengers, the Google service | **off**; not switchable in the first version | chat history and mail on the provider's disk; they belong on the primary |

### 6.4 Accounts: secondary of an owned primary

- **Default and only option in the first version:** the cloud node is a **secondary** that pins the owned primary (AUTH §7) by its id and its overlay name, with the primary's gate CA pinned over the pairing (§4.4 step 7): it keeps no accounts, no password hashes, no tokens, no signing key, and only its own service account's key (§4.4 step 7); it holds the primary's public key and a 60-second answer cache in memory, and forwards the sign-in routes to the primary over the overlay.
- **It refuses requests without credentials from its first release.** Before 1.0 a gate serves and counts a request with no credential (AUTH §10, `auth_enforce = false`); a cloud node sets `[node] auth_enforce = true` and the setting cannot be turned off there, as AUTH §7 rules for the Windows and Mac nodes at 1.0. With the primary unreachable and the bearer not cached it answers `401` "authentication server unreachable" (AUTH §7), so a cloud node never serves anyone the primary cannot vouch for.
- **A cloud primary** (question CN3) would put on the provider's disk the users, the password hashes, the refresh tokens, the API keys, the signing key and the overlay's control plane with its management token and CA key. Default: not offered; reconsidered on the owner's word for the "team without hardware" case, with its own threat section.

---

## 7. Cost safety

### 7.1 What bills, and when

| Item | Running | Stopped | Destroyed |
|---|---|---|---|
| Machine and card | yes, per second after the first minute **[P]** | no | no |
| Boot and model disks | yes | **yes**: about 0.10 USD per GB and month for balanced disks **[E]**, so about 11 USD a month for 50 + 64 GB | no (unless `--keep-model-disk`: the model disk keeps billing) |
| Ephemeral public address | yes, a small hourly charge **[E]** | no (released) | no |
| Network, subnet, firewall rules | no | no | no |
| Traffic out | per GB beyond the free amount **[E]**; prompts are small, a `sync-model` *from* the cloud node is refused | – | – |

### 7.2 The stops, none needing the managing node or a credential on the machine

1. **Idle stop** (default 30 minutes, `--idle-stop`, `0` disables it): a systemd timer on the cloud node reads the gate's request counter (point 4); after the idle time with no request and no lane lease, it stops the gate and runs `shutdown -h now`. A shutdown from inside the machine stops it at the provider **[P]**, and stopped machines do not bill the card. No API call, no credential.
2. **Maximum run time** (default 8 hours per start, `--max-run`): set on the machine at the provider (its scheduling option `max-run-duration` with the termination action *stop* **[P]**, verified by trial row T6). The provider stops the machine at that time even if the machine hangs, the network is down or the managing node is off.
3. **The monthly cap** (required at `create`, `--monthly-cap <amount>`; no default amount, question CN9): `ragon-admin cloud` keeps a meter on the primary (the one managing node, §0.3): running seconds per machine, read back from the provider's own start and stop times of each machine rather than only the meter's memory, times the quoted price, plus every disk's charge for the **whole** month, rounded up. At 80 % it warns in `status`, in the Admin UI and through the owner's existing notification path; at 100 % it stops every cloud node of that project and refuses `start` until the next month or a raised cap. **The provider enforces the rest:** a machine's maximum run time is set (`set_scheduling`) only while it is stopped, at `create` and at every `start` (the provider may not change it on a running machine; T6 checks), to the shorter of `--max-run` and the hours the cap can still pay at that machine's price **after** what the machines already running have reserved (each running machine holds its own maximum run time times its price). A start the cap cannot cover for at least one hour is refused. So the cap holds even if the primary goes offline after the start.
4. **The idle stop counts only real use**: the timer reads the gate's count of authenticated inference requests and open streams, and a lane lease; health reads (`/v1/models`, `/metrics`) and unauthenticated requests do not keep a machine running. It is a root unit, so a user process on the node cannot hold it off by touching a file.

**Stated plainly:** the meter is an estimate from public prices; the provider's bill is authoritative and arrives later; credits and discounts are not modelled. A **budget in the provider's billing console only sends alerts, it does not stop anything [P]**; `cloud check` prints the console steps to set one at the same amount as a second signal. Ragon never needs billing permissions for this.

### 7.3 What happens to data

| Event | Machine | Disks | Overlay peer, pairing, service account | Data on the node |
|---|---|---|---|---|
| Idle stop, `cloud stop`, spot interruption, max run time | stopped | kept, billing | kept | kept (model, node id, logs) |
| `cloud start` | started | – | – | the node comes back as itself: same id, same overlay name, same pin |
| `cloud destroy` | deleted | deleted (model disk kept with `--keep-model-disk`) | revoked and removed | gone with the disks; the provider's own retention of deleted disks is the provider's (§8) |

### 7.4 The "what is still billing" line

`cloud status`, the end of every command and the Admin UI's Cloud section print one line per node and one total:

```text
burst-1  running 2 h 13 min  machine ~0.85 USD/h, disks 114 GB  ~1.90 USD this run  idle-stop in 24 min, max-run at 18:40 UTC
burst-2  stopped since 12-16  disks 114 GB still billing (~0.37 USD/day)
Project total this month: ~23.10 of 80.00 USD cap. Billing now: 1 machine, 4 disks. Nothing else marked ragon-managed exists.
```

The last sentence is the leak check (§7.5) run on every status.

### 7.5 `destroy` and the leak check

`destroy` stops the node, revokes the overlay peer on the primary (`remote revoke`), removes the pairing (`node remove`), the node's service account on the primary and every `authorize-peer` key it granted (on the other owned nodes' side, their pairing records), deletes the machine, then the disks, the firewall rules, the subnet and the network, each found by its mark (§2.1: labels on machines and disks; name, description and parent network for the rest). **The leak check** then lists every machine and disk in the project labelled `ragon-cloud-node=<name>`, every network, subnet and firewall rule named or described as that node's, and every machine, disk, address and rule in the node's network whatever its mark; anything found is named with its price and the command exits 1. `cloud list` runs the same check across all nodes and names orphans (marked resources with no state file on this node, for example after a managing node was reinstalled).

---

## 8. Security

### 8.1 The threat model of a node on someone else's hardware

| Party | Can see or do | What the design does |
|---|---|---|
| **The provider** (and anyone who can compel it) | Everything on the machine: the disks, memory including the card's, the prompts and answers in flight inside the machine, the model's weights. Metadata of every connection. | **Nothing technical removes this.** A cloud node means trusting the provider with what the node processes. The design minimises what the node holds (§4.5: no history, no repositories, no accounts) and says so in `cloud plan`'s first line. Disks are encrypted at rest by the provider with keys it holds **[P]**; that protects against a lost disk at the provider, not against the provider. |
| **People with roles in the customer's project** | Read the instance data (the join key until removed, §4.4), stop or delete the machine, attach a disk elsewhere and read it, change firewall rules, read the provider's audit logs. | The join key is one use and short; `status` detects an inbound rule; a disk read elsewhere holds only the model and logs. Project roles are the customer's to restrict; `cloud check` warns when the service account has more than §3.2. |
| **The internet** | Sees a public address that answers nothing. | No inbound at two layers (§5.2). |
| **A compromised cloud node** | Its overlay peer reaches what the overlay policy allows; it can lie in answers to prompts; it can read prompts sent to it. | The policy of §5.6 confines it to the primary's sign-in routes; no cloud credential on it (§4.3), so it cannot touch the project; it holds no accounts (§6.4); its one credential is its service account's user-role key, usable only on the primary's sign-in routes and its own gate (§4.4 step 7), and no SSH key of its own is authorised on any owned machine: the pairing authorises keys *on* the cloud node, never the reverse. |
| **An agent's sandboxed command on the managing node** | Can read the home folder (SECURITY_REVIEW). | Either route's credential sits root-owned behind the root helper, nothing under the home folder (§3.3); an agent with full access is named in §8.3. |

### 8.2 What "Ragon sends nothing" means for a cloud node

- **Dreamference receives nothing.** No telemetry, no registration, no licence call, no price lookup through us: the price catalogue is the provider's, read by the customer's node with the customer's credential.
- **The provider receives what running a machine there means:** the machine's existence, size, running time and bill; the image it boots; the network metadata; and, technically, everything on the machine (§8.1). The provider's audit log in the customer's project records every API call `ragon-admin cloud` makes, under the service account's name; that is the customer's record, not ours.
- **Prompts travel inside WireGuard** from the client to the cloud node, relayed by the box or peer to peer, and inside TLS under the node's pin at the gate (REMOTE_ACCESS §16.4). Neither the box nor the network between can read them. The machine itself can.
- The user guide says this in one paragraph, and `cloud plan` prints its first sentence: "A cloud node runs on <provider>'s hardware in your project; <provider> can technically read what the node processes."

### 8.3 What we promise, and what we do not

| We promise | We do not promise |
|---|---|
| No public port; no inbound rule; the overlay as the only path | Protection from the provider or from someone with the customer's project roles |
| No cloud credential on the cloud node; the least-privilege role of §3.2 | That an agent with full access on the managing node cannot use the managing node's cloud credential; nor that a sandboxed agent on the primary cannot read the primary's pairing key (`~/.ssh/ragon-node_ed25519`, under the home folder like every node's) and call the cloud node's forced command with it, `authorize-peer` included: the same class of exposure as REMOTE_ACCESS §1's management token |
| No accounts, history, repositories or mail on the cloud node by default | Confidentiality of the model's weights (they are public weights anyway) |
| Prompts encrypted in transit end to end between the client and the cloud node | Confidential computing: memory encryption against the host (not on the trial's card; a later option, question CN7) |
| A price before create; stops that work with the managing node offline; a leak check after destroy | The exact bill: the meter is an estimate |

### 8.4 Security items this feature needs before 3.0 (owner's ruling: hardening beyond the enterprise items is 3.0)

Each is asked separately (§11). Recommended to bring forward with this feature:
1. **The overlay policy for cloud peers** (§5.6, CN6). Without it, a cloud node is a full peer of every owned machine.
2. **The credential behind the root helper**, for both routes (§3.3, CN2).
3. **Egress locked in service** (§5.4, CN5).
4. **A cloud node refuses requests without credentials** before 1.0 (`auth_enforce = true`, §6.4), and **the primary's gate answers a cloud peer only on the forwarded sign-in routes** (§5.6 point 4).
Recommended to leave in 3.0, stated in the user guide: disk encryption keyed from the owned side (a LUKS model disk unlocked over the overlay at each boot: protects nothing the provider cannot already read while running), confidential computing, certificate rotation of the cloud node's gate CA (the 3.0 PKI item).

---

## 9. Tests and a gate

### 9.1 Without a cloud: the suite (offline, as every Ragon test)

The `FakeDriver` holds projects, quotas, prices, marked resources and machine states in memory, and can fail any call. `tests/conftest.py` refuses any connection to the provider's API hosts and token endpoint, as it refuses Docker and the model ports. Rows:

- **Every command's dry run** prints its `would:` lines and makes no driver call that changes state.
- **Idempotency:** `create` interrupted after each of its steps, then run again, converges to one machine, one network, the right rules; same for `destroy`.
- **Never an inbound rule:** a property test over every request `create`, `resize`, `update` and `start` build: no ingress rule, never the `default` network, never a service account or API scope on the machine, machines and disks labelled, networks, subnets and rules named and described as the node's.
- **The first boot:** the generated script joins the overlay before anything else, writes the `DOCKER-USER` drop rule beside `ufw`, and makes no account but `ragon`.
- **The join key:** cleared after connect, with the startup, shutdown and user-data keys overwritten by a script that does nothing; revoked and reported when the peer does not connect in 30 minutes; minted with the `ragon-cloud` group only.
- **Host-key pin:** a host key differing from the attested one ends `create` before any login and revokes the peer; the entry is re-keyed to `ragon-node-<id>` after provisioning; the managing node's unrestricted key is gone from the node at the end of `create`.
- **The overlay policy:** the order of §5.6 (the owned policy proven before *All ↔ All* is disabled, re-enabled on failure) and the primary gate's narrowed routes for a cloud peer.
- **Accounts:** a cloud node's configuration always has `auth_enforce = true`; its service account is made by the primary locally, never through `POST /ragon/v1/nodes` from the node; the canary runs with its key.
- **Pairing and update:** `cloud pair` refuses a cloud node as `--with`; `authorize-peer` and `self-update` are accepted only from the key tagged as the primary's; `self-update` refuses assets whose checksum is not in the signed list.
- **Cost:** quote arithmetic, the 15-minute plan expiry and the 10 % price-move refusal, the meter, the 80 % warning, the 100 % stop, the max-run time shortened to the cap's remaining hours, the idle unit's content.
- **Leak check:** an orphan resource left by a failing delete makes `destroy` exit 1 and name it.
- **Credentials:** no credential in a log, a state file, an argument or a repository file; the key file only through the helper verb (tested with the helper's stand-in).
- **Logs carry no prompt text:** the gate and engine log lines of a canary request contain no part of the prompt.
- **The Admin API:** every `cloud-nodes` action is in the catalogue and the reference (`every_catalogue_action_is_in_the_reference`), `create` and `destroy` refuse a key, a destroy without the typed name is refused.
- **Overlay policy:** the NetBird policy requests `create` sends to the primary's management (against REMOTE_ACCESS's management stand-in).

### 9.2 With a real cloud: the gate rows

| Row | What | Machine | Cost **[E]** |
|---|---|---|---|
| G1 check | `cloud check` against a project with the role of §3.2 and none more; then with one permission removed (named), with quota zero (refused, with the console step) | none | 0 |
| G2 create, no card | the whole sequence on a small CPU machine with the model server replaced by the gate's canary stand-in: network, rules, join, host-key pin, provision, pairing, secondary of the primary | `e2-standard-2` | under 1 USD |
| G3 outside view | after one `cloud stop` and `cloud start` (the rules must survive a reboot): a port scan of the public address from a machine outside: every port filtered; the same scan from a second machine **inside the same provider network** with a temporary ingress rule (the host firewall and the `DOCKER-USER` rule alone must drop it; the rule is deleted after); from a `ragon-cloud` peer, the owned peers' ports are closed except the primary's gate, and its inference routes answer `403`; a packet capture on the relay box during a prompt: only ciphertext (REMOTE_ACCESS §9 acceptance 2) | as G2, plus a small second machine | under 1 USD |
| G4 serve | the card the trial chose: `server start`, canary, a `ragon exec` from an enrolled client by `ragon node use`, a Night Shift lane task | trial's card | 2 to 10 USD |
| G5 stops | idle stop fires; max run time fires with the managing node switched off; the cap's 100 % stop; a spot interruption (if spot is offered) | trial's card, short | 1 to 5 USD |
| G6 destroy and leak | `destroy`; the leak check clean; **the next day**, the provider's billing report shows no charge for that node after the destroy time | – | 0 |
| G7 audit | `audit egress` on the cloud node and on the managing node with their declared exceptions | as G4 | in G4 |

Who runs them: a coordinator job on the fleet, with the credential the owner placed (owner ruling of 2026-12-09), on the 100 USD credit. Total about 15 to 25 USD per full gate run **[E]**; G2, G3 and G6 alone (no card) under 2 USD and run on every change to `dreamference/cloud/`.

---

## 10. Build plan, questions and the trial

### 10.1 Rows

One agent-day is one focused day of one worker.

| Row | Work | Agent-days | Needs |
|---|---|---:|---|
| CN-T | **The trial** of §10.3 (no product code) | 1 | quota granted |
| CN1 | Driver interface, `FakeDriver`, state files, labels, conftest guard | 2 | – |
| CN2 | Google Cloud driver: REST calls, key-file and impersonation tokens, the helper verbs and their install by `host setup`, `testIamPermissions` with sentinels, the required APIs, quota and the public price catalogue | 3.5 | CN1 |
| CN3 | `check`, `plan`, `create`, `status`, `start`, `stop`, `destroy`, `list`, dry runs, idempotency | 3 | CN2 |
| CN4 | First-boot script (join first), instance-data join and clearing, host keys from guest attributes, `node provision --role cloud-engine` with the x86-64 assets, the inference-only profile, host firewall with `DOCKER-USER`, `auth_enforce` and the service key; the primary-tagged key with `authorize-peer` and `self-update`, `cloud pair`, the helper's `os-security-update` | 5 | CN3, REMOTE_ACCESS §4.5 code |
| CN5 | Cost safety: meter, caps, idle unit, max run time, billing line, leak check | 2.5 | CN3 |
| CN6 | Network: per-node network, rules, egress windows and their refresh from the box's names, the overlay groups and policies, the primary gate's narrowed routes for cloud peers | 3 | CN3; question CN6 |
| CN7 | The directory: overlay nodes in `/ragon/v1/nodes` with the full gate CA, `ragon node list` and `node use` from it (launcher and locator, both byte-identical copies) | 2.5 | CN4 |
| CN8 | Platform entry and recipe for the chosen cloud card, host safety on it | 2 to 4 | CN-T; for the G4, RTX_NODES' Linux x64 build |
| CN9 | Admin API actions, Admin UI Cloud section, five-language strings | 3 | Admin API registry on `next/0.9.11` |
| CN10 | User guide, `docs/dev/cloud-node.md`, egress audit's declared exceptions | 1.5 | CN3 |
| CN11 | The real-cloud gate of §9.2 | 1.5 | all |
| | **Total** | **31 to 33** | longest chain CN1 → CN2 → CN3 → CN4 → CN7 → CN11 |

Every row is reviewed by a reviewer who did not build it. **Release:** default after 0.9.11 (question CN11): 0.9.11 is full, and CN8 depends on the RTX rows.

### 10.2 What must be proven first

Before CN8 and before any promise of a supported cloud card:
1. The card's quota can be had in the project (new projects usually start with a GPU quota of zero; raising it is a console request that can take hours or days).
2. Which engine serves the default model on the card, and at what context and sessions (§4.2).
3. That the provider's maximum run time stops a machine with the managing node offline (§7.2).
4. That the permission list of §3.2 is complete and minimal.

### 10.3 The L4 trial

Run by a coordinator job in the owner's trial project on the credit, the machine stopped between steps and destroyed at the end; results in the job's report and §12 of this spec.

| Step | Do | Pass, or what it decides |
|---|---|---|
| T0 | Request quota: one L4 in one region (and the all-regions GPU quota), and one RTX PRO 6000 | quota granted; the time it took goes in the report |
| T1 | Enable the four APIs of `cloud check` (Compute Engine, Cloud Resource Manager, IAM Credentials, Cloud Billing); create the custom role of §3.2 and a service account; create the network and rules by hand with the provider CLI as §5.2 says (confirming which of them take labels); `testIamPermissions` and the policy troubleshooter for each call the steps below make | the permission list confirmed or amended |
| T2 | `g2-standard-8`, Ubuntu 24.04, the distribution's driver; `nvidia-smi`: name, memory, compute capability; the memory free after the driver | 8.9 and about 22.5 GB confirms §4.1 |
| T3 | `ragon-serve`'s Linux x64 image (RTX_NODES' `sm_120a` build, if it exists by then) with the default model | **expected to fail**: no kernels for 8.9 and no FP4 instructions. A pass would be a surprise worth a report of its own |
| T4 | The same weights on the alternative engine of the registry (`server start --engine sglang`) if its pinned build offers a fallback for NVFP4 weights on an 8.9 card; measure the memory left, the largest context that loads, and one decode speed | a context and a speed, or "does not load" |
| T5 | Only if T4 loads: the NVFP4 canary and the tool call (`server start`'s checks) | the checks pass or fail |
| T6 | A machine with `max-run-duration` 10 minutes and termination action *stop*, the managing side disconnected; then try changing the maximum run time of a running machine | stops by itself in time; whether a running machine's limit can be changed (§7.2 assumes not) |
| T7 | Stop, start, destroy; the billing report the next day | nothing billing after destroy |

**The outcomes, and what follows:**
- **T4 or T5 fail (expected):** the L4 is not a serving card for the default model. The product's cloud card is the G4 (the owner's ruled L-RTX-G), proven by RTX_NODES' rows and G4 here; the L4 remains useful only for the no-card gate rows' bigger sibling, if at all. Nothing in the product offers it.
- **T4 and T5 pass with a usable context** (default bar: at least 32,768 tokens and one session): the L4 is a candidate second cloud card. It still needs the platform quality bar (PLATFORM_QUALITY: no drop of 3 points or more) and an owner ruling, because RTX_NODES' rules name `ragon-serve` as the one engine family and refuse other cards (R4); serving it through another engine family would reverse that decision (question CN1).
- **A smaller packing on the L4** (a 4-bit checkpoint of another format) is a different model entry with its own quality night; out of this trial.

**Cost of the trial [E]:** T2 to T5 about 3 to 4 running hours on the L4 (about 3.50 USD), T6 and T7 under 1 USD on a small machine, disks for the days in between about 1 USD; with an hour of G4 to confirm detection, under 10 USD of the 100 USD credit.

---

## 11. Questions for the owner, each with its default

| # | Question | Recommended default |
|---|---|---|
| CN1 | Which card does the product support for a cloud node? | The G4 with the RTX PRO 6000 (your ruling Q122), through `ragon-serve`. The L4 only if the trial shows the default model at 32K context or more **and** you rule on the engine it needs. |
| CN2 | How does `ragon-admin` get Google Cloud permission? | A key of one least-privilege service account (your own fleet's route), kept root-owned on the primary behind the root helper, one-hour tokens in memory; impersonation for organisations that forbid keys, its credential kept the same way. Nothing under the home folder, where an agent's sandboxed command could read it. |
| CN3 | May a cloud node be the primary (the "team without hardware" case)? | No, not in the first version: a cloud node is always a secondary of an owned primary. |
| CN4 | The inference-only profile: no web threads, forge, messengers or Google service, jobs off? | Yes; jobs switchable per node at create, the rest not switchable in the first version. |
| CN5 | Egress locked to the relay box in service, open only while provisioning and updating? | Yes, with `--egress open` for an owner who prefers peer-to-peer paths; an ephemeral public address, no NAT gateway. |
| CN6 | Bring the overlay policy for cloud peers forward from 3.0, with `auth_enforce` on cloud nodes and the primary gate's narrowed routes for them? | Yes: NetBird's *All ↔ All* replaced by policies among three owned groups (primary, nodes, clients; no change between owned peers), cloud peers in `ragon-cloud` reaching only the primary's sign-in routes (§5.6); cloud nodes refuse requests without credentials from their first release. |
| CN7 | Disk encryption keyed from the owned side, or confidential computing? | Not now; both stay in 3.0, and the user guide states that the provider can read what the node processes. |
| CN8 | Spot machines? | Off by default; `--spot` allowed, recommended only for lanes. |
| CN9 | Cost defaults? | A monthly cap required at create (no default amount); idle stop 30 minutes; maximum run 8 hours per start. |
| CN10 | Where does the model come from? | Hugging Face at the pinned revision with every file checked against the managing node; `--model-source copy` for customers who forbid downloads. |
| CN11 | Which release carries it? | After 0.9.11 (0.9.11 is full; the engine side depends on the RTX rows). The trial runs now. |
| CN12 | Admin API: may a key create, resize or destroy a cloud node? | No: interactive only, with the second step and the plan id or the typed name as confirmation; stop and update with an operate key, start with an operate key plus the second step and the price confirmed. `ragon-admin cloud` runs on the primary only. |
| CN13 | A hung cloud node: may `node power-cycle` stop and start it? | Yes, as `cloud stop --now` plus `cloud start` (no reset permission is needed). |
| CN14 | May this specification be published in the public repository? | Yes. |
| CN15 | May a cloud node be updated through its pairing (`self-update`, reversing FLEET §8.3 for cloud nodes only), so that no unrestricted login key stays on it? | Yes: version never lowered, signed checksums, hash-pinned dependencies, security updates through one argument-less helper verb. |

---

## 12. Changes to other specs when this is built

- **RAGON_NODE §4:** a fourth bind profile, "cloud node": the model gate and sshd confined to the overlay interface by the host firewall, no advertisement, no SearXNG, no `ragon web`; and the README's "Accepted by design" rows for `0.0.0.0` binds name the LAN only, not a cloud node.
- **RAGON_NODE §11:** "Nothing new reaches the internet" gets its exception: traffic to a cloud node crosses the internet inside WireGuard and TLS.
- **RAGON_REMOTE_ACCESS §4.5 and §10:** the instance data as a join channel (§4.4 here); the groups and policies of §5.6 replace the all-to-all non-goal once a cloud node exists.
- **RAGON_REMOTE_ACCESS §16.4.2:** the pinned primary's node list as a source of a node's pin (§5.5 here).
- **AUTH §7, §10 and §13:** "a cloud node is never the primary" and "a cloud node refuses requests without credentials from its first release" beside the Windows and Mac nodes' line; a secondary pinned by overlay name (`node primary <id> --via <overlay name>`); the cloud node's service account made by the primary locally (no `POST /ragon/v1/nodes` from a cloud peer); the primary gate's narrowed routes for `ragon-cloud` peers.
- **RAGON_RTX_NODES §2 and §10:** the trial's results; the L4 row, refused or a candidate.
- **RAGON_EGRESS:** the declared exceptions of §5.4.
- **RAGON_NODE §13.2 and §15.3:** `serve-job --primary` on a cloud node with `authorize-peer` and `self-update`, and on owned nodes with `pair-key`, `pair-install` and `pair-remove` (`node add --primary`); `cloud pair` in place of `node add` for a node with no password.
- **RAGON_FLEET §7:** `node provision --role cloud-engine`, the root helper's `os-security-update` and `cloud-token`/`cloud-forget` verbs, whose root steps were done by the first boot, which fetches the x86-64 assets on the node and removes the managing key at the end.
- **RAGON_ADMIN_REST_API:** the `cloud-nodes` resource of the primary (§2.4); a cloud node reached through the SSH fallback permanently (it has no Admin listener); `cloud check --key-file` and `cloud forget-credential` declared CLI-only.
