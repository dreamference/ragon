# Node-to-node calls on the Admin API (0.9.11)

How `ragon-admin` commands aimed at another node, and every node-to-node call, move from SSH to the target node's official Admin REST API. The row per operation is [`contracts/admin-api/remote-map.json`](../../contracts/admin-api/remote-map.json); `tests/test_admin_remote_map.py` fails when an operation or a caller has no row. Status: mapping only; no call is routed to the API yet. The points marked *proposed* await a decision.

## Local and remote

- **Local commands stay local.** A command that acts on this node runs as before, with the web service stopped or not.
- **Remote** means the command reaches another node. Every such call goes through the pairing: `NodePairing.run` / `NodePairing.ssh_command` in Python, `Command::new("ssh")` in `node_pairing.rs` and `node_model_transfer.rs`, and for the Admin pages `ragon-admin node admin-hop`, which gives the web server the SSH command for a member. These are the only places the routing changes.
- **A command orchestrated here with several targets** (`node provision`, `forge move`) stays orchestrated here; each step on a target is one remote call.

## Four kinds of operation

| Class | What it is | On the API |
| --- | --- | --- |
| `hop` | The primary-signed Admin envelope (`admin-action`, `admin-job`) | The same envelope, sent to the member's API instead of SSH. The member checks it again, as now. |
| `action` | A catalogue action the target runs | That action's route. Few operations are of this class. |
| `peer` | A step the target runs that no catalogue action names (job submit, Night Shift hand-over, Forge move steps, power plug, wipe) | Needs a named node-to-node operation. *Proposed:* one `peer.<verb>` action per row, which the target's API carries out by the same `serve-job` code, so there is still one implementation. The first three are `peer.info`, `peer.night-status` and `peer.job-list`, which answer the `info`, `night-status` and `job-list` verbs (row class `action`; no sender uses them yet). `peer.job-list` only reads: unlike the verb it prunes nothing and settles no record on disk. `model-have` has no action: only the Windows node's native code serves it. |
| `stream` | Bytes in or out (git packs, model and adapter files, Forge backup, job results) | Needs an upload or download operation with the same checks. |

The map's `commands` section goes the other way: every remote-capable command (the `node`, `forge`, `night` and `swe-bench` command trees, the matching catalogue actions and every action that names a node), with the operations it uses today, `local`, `bootstrap` or `no-cli`. `call_sites` counts each Python call that sends a pairing request, and `native_commands` lists the `ragon node` words of Windows. The test fails on a new verb, call, `ssh` user or command that the map does not cover.

- `backup now` runs on a member as a job (`admin-job`): the start is the action's own route answering `202 Operation`; status, log and cancel are `GET operations/{id}`, `GET operations/{id}/log` and `POST operations/{id}:cancel`.
- `node provision` copies weights over its own provisioning SSH session, which is bootstrap; over the pairing it asks `info` and `start`, and with `--role` sets up Forge mirrors.

## Who serves an operation

Linux nodes answer with `ragon-admin node serve-job` (Python). Windows and Mac nodes answer with `ragon node serve-job` (Rust), which carries a smaller table: no `admin-action`, no `admin-job`, no model-adapter, Forge, power or wipe operations. `served_by` in the map records this. The Admin runner on Windows and Mac has to close the hop rows before those members are on the API.

## Access: from the pairing key to the node key

Today one SSH key per sender, restricted to `serve-job`, grants every operation in the table, with no scopes. On the API (*proposed*):

| Today | On the API |
| --- | --- |
| Pairing key in `authorized_keys`, forced command | A node-to-node admin key held by the sender for that one target, stored owner-only beside the pairing record. |
| Every verb allowed | The row's `scope` (`read`, `operate`, `admin`) caps what the operation needs; `admin` rows are destructive and carry the confirm field naming the target. |
| `unpair` removes the SSH line | Also revokes the node key. `node remove` revokes it from the sender's side. |
| Admin pages: the primary signs an envelope with the person's identity and the action | Unchanged. The node key authenticates the sending node only; **it cannot act as an administrator by itself**, and a `hop` call needs the envelope. |
| `wipe` needs a one-time token on standard input | Unchanged, in the request body. |

**Primary-only and person-only grants do not move to the node key.** Accounts, groups and fleet limits (primary-only), the messenger group actions (primary home owner, keys refused), feedback (a signed-in administrator), key minting and one-time secrets stay as the catalogue and the accounts service decide them today. A node key opens none of them.

## Old nodes and version negotiation

The rules are those of the specification's "Node-to-node transport and SSH fallback" section; this is how the CLI applies them. The sender settles the transport **before** it dispatches anything that changes the target.

| What the sender finds | What it does |
| --- | --- |
| The target's API lists the operation | Uses the API with the node key. |
| The target is a known older version (its `info` answer over the pairing) | Uses SSH and says so (not built yet: nothing reads the version). |
| The listener answers, but with an error (502, 503 and 504 included) or a list that lacks the operation | Reports it. The list holds only what the key may do, so no SSH. |
| The endpoint is unreachable before dispatch (refused or timed out; a node enabled with `--no-web`, or whose web UI only listens on itself) | Uses SSH and says so. |
| A 404 with no trusted version that explains it | Does **not** take it for a missing API: a refusal can be concealed as 404. Reports it. |
| Certificate or pin does not match | Stops. No SSH. |
| The target refuses the credential, role, policy, confirmation or rate limit | Reports the refusal. No SSH. |
| The connection is lost after a change may have started | Recovers the receipt with the same request ID. SSH only when the target can establish that nothing started and claim the same intent; otherwise the outcome is reported as unknown. |

A fallback is taken only where SSH can apply the same target, grant, confirmation, audit and deduplication checks; otherwise the operation is reported unavailable. The line said: `<node>: no Admin API (<reason>); used SSH.` With a node key stored, `node status`, `start`, `stop` and `set-model` sent over SSH are also written to the sender's Admin audit with the reason (`node_api_fallback.py`).

SSH stays on the receiving side: an older sender keeps working against a new node. Setting up a node (`node add`, `node provision`, `node prepare`, `node authorize`) reaches a machine that has no API or no node key yet and stays on SSH.

## What the sender has today

`dreamference/node/node_api_route.py` settles the transport by the table above. It reads the node key from `<pairing record>.api.json` (owner-only; `node`, `url`, `ca`, `key`), asks the target's `capabilities` list what it offers, and answers `api`, `ssh` or `stop`. `ragon-admin node status` uses it, sending over the API through `node_api_command.py` and printing the typed `Server` fields rather than the text SSH streams. `start` and `stop` stay on SSH because the node serves no operation to follow, so their exit status would be lost; `set-model` stays because over SSH it also starts the model, which `main-model.set` does not. No node mints or accepts the specification's node-to-node Admin key yet, and the delegated actor has no wire form, so the key file and bearer header are provisional and every command goes over SSH.

The server side still needs:

1. A node key on the target that is not a person's key: bound to the sender's node id, limited to the actions of the map's `action` rows, refused for accounts, groups, key minting and one-time secrets.
2. Its mint at `node add` over the SSH bootstrap, and its revocation by `unpair` and `node remove`.
3. A route that answers a command's own output, or a CLI that prints the typed answer: `status` over v1 returns a `Report`, not the text `serve-job` prints.
