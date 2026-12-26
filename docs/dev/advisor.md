# Advisor (preview)

SKELETON. Structure and limits only. Every number on this page is a `TODO(report)` marker that names the
report that will supply it; nothing here is measured yet, and the page makes no comparison with any public figure.

## What it is

The Advisor is a second, larger model that Ragon asks for advice after a failure. Two boxes hold one model
between them, one half on each, and answer the same API as a normal node. It starts as a first-version
service: advice after a failure, from the summary, the patch and the test output Ragon sends.

- When Ragon asks: on request with `/advisor <question>`, and by itself when the same test still fails after
  two fix attempts. Night Shift also gives a failed task advice and a retry.
- What the user sees: a short "Advisor" line in the session (when it was asked, what it said). Advice is shown
  in a few lines and Ragon then applies it. The Admin page shows pair state, queue and history.
- What stays local: every call is recorded on the machine only (when, how long, whether the retry passed).
  Nothing leaves the machine. Advice that led to a pass is kept on the node, per project.

## What you need

- Two paired nodes of the first supported kind (a network pair of Spark-class boxes). Later kinds are not
  covered here.
- The two boxes are paired through the existing node pairing and keys. The link between them is always encrypted.
- Disk: about 204 GB free on each box. Weight files are downloaded whole, and every weight file of the pinned release holds tensors of both halves, so each box downloads and keeps all of them. Setup prints the exact size, counts only the files that are still missing, and refuses before the download when the disk has no room for them.
- Memory: the Advisor may use nearly all of each box's memory while it is loaded. TODO(P-load report): memory per box.
- A link that setup measures. Wi-Fi is allowed, and setup refuses a link that is too slow. TODO(P-speed report): minimum link figures.
- The model comes from Hugging Face (a public 4-bit checkpoint), is verified by hash, and is converted on the box.

## Setup

Setup is both a `ragon-admin` command and a page in Admin.

- `ragon-admin advisor setup --half {0,1} --peer NAME [--keep-desktop]`: which half of the model this box runs, and the other box's name. Without `--keep-desktop` the box goes text-only.
- `ragon-admin advisor status`: the pair's state (exit 3 when it is not set up).
- `ragon-admin advisor text-only {on,off}`: switch the desktop off or back on.
- `ragon-admin advisor remove [--purge]`: remove the Advisor; the model stays on disk unless `--purge` is given. When some of it could not be deleted, as Windows refuses for a file that a program has open, it names the folder and exits 1; the same command can be repeated.

Setup needs the Advisor's engine program, `ragon-glm53-pair`, on the PATH. Releases do not include it yet. Without it, setup says that the Advisor is not available on this box and changes nothing, and status says the same.

Before every stage process, on either box, Ragon ends a leftover raise of the kernel's low watermark above 512 MiB, reads `/proc/sys/vm/lowmem_reserve_ratio` once (twice at most, never while a raise is up) when the kernel's fixed reserve still keeps more than 512 MiB of a raise that is over, which makes the kernel work the reserve out anew, and drops the normal model's weight files from the file cache, without root and without changing a setting; `engine.log` says what was given back.

Setup reports success only once the half it started listens on its own port. It does not wait for the other box: `status` tells whether the pair answers. If a step fails, or setup is interrupted, the boot target, the pairing files and an earlier setup are put back, and the downloaded model is kept. The engine's process waits until its number is recorded, so a setup that dies at any moment leaves nothing running that `remove` cannot stop. If `remove --purge` deletes the model while a setup is still downloading it, that setup fails and starts nothing. `remove`, unpairing and a new setup stop an answer that is being computed and return after its memory is free; an engine that does not stop is reported as an error.

With the program installed, half 1 listens for the link and half 0 answers `/v1/models` and `/v1/chat/completions` on this machine only (127.0.0.1:8730). `ragon-admin advisor status` says "answering" only while the started process itself serves and both halves are whole and belong together. Half 0 decides this, for its HTTP front, for its own `status` and for half 1, which asks it over the pair's ssh:

- Each half checks itself: every model file that setup verified is there with its size, no other weight file lies beside them, and the engine program is the one setup recorded. This reads no weights, so a damaged file of the right size is found only by the next setup, which checks the hashes.
- Half 0 asks half 1 over the stage link itself (mutual TLS with the pairing's keys; an open port alone does not count). The question does not disturb an answer that is being computed.
- Half 0 then asks the other box over ssh which half its running engine process is, and with which program, model and layer split. Another program build, another model, another split or the same half on both boxes is not healthy.

An engine program that was replaced or updated after setup is not healthy either, until setup has run again on both boxes. `status` says what to do when files are missing. Under air-gap `on`, `ragon advise` still asks an Advisor that setup installed on this box, because its other half is the node you paired. Every removal of a pairing stops the Advisor first, on the box that is asked, and only then takes anything away: keys, the wipe token, the pin of the primary, the cluster's certificate and the pairing's id. If the Advisor does not stop, all of these and the setup's record stay, and the same command can be repeated. When you unpair a node, its Advisor's setup here is kept until that node has confirmed the removal or you chose local-only cleanup; if it does not confirm, the message says how to start the Advisor again. When a primary removes a node from its cluster, the part on this box is finished at once and the node is asked again every minute until it has cleaned up too. On Windows the service manager stops and removes the stage's service.

A box can hold a stage that this account's setup did not make, so ownership is proved and never guessed from what two setups may have in common, such as the half, the peer's name, the model folder or the program. On Windows, setup makes a random id, records it and registers the service with it in the display name (`Ragon Advisor stage ID`); a repeated setup keeps the id. On Linux the proof is the process that this account's setup started.

- The id is the recorded one: the removal of its pairing stops the stage.
- Both ids are there and differ: the stage is another profile's setup. It keeps running, the removal goes on and says so. A wipe refuses, because the two setups may use the same model folder.
- An id or the record is missing or damaged, also after a setup by an older Ragon that made no id, or the setup kept nothing of its peer: every pairing stays, and one sentence says to run `ragon-admin advisor remove` on that box first.

A wipe deletes the record and the model, so it stops this profile's stage whichever paired node asks for it. While the stage does not stop, the key of the node that asked and all data stay. Then the key goes, and after it the data.

A removal that is cut off is finished by no other removal, not even by the same one: nothing on the box would prove whose the rest is. What is left is inert: no stage can start from it. It holds up neither a new pairing nor the removal of one. Every removal of a pairing on that box and `ragon-admin advisor status` say that it is there and name the command that deletes it, `ragon-admin advisor remove`. A removal that was asked for from another node says it there too, with the name of the node that keeps the parts. Whom the parts were set up with is not read, so a file that cannot be read holds up nothing. A new setup and a wipe clear it too. Two states count as left over: files of the link without the record of a half, and, on Windows, a record whose stage is not registered. Where the stage only stopped, the setup is whole, as after a restart of the box, and the removal of its pairing ends it.

While a Windows stage is registered, every command that compares or changes it holds one lock for the whole box, in a folder that only administrators can write (`RagonAdvisor` in the Windows folder). So these commands need an administrator then, and so does removing a pairing. A command that cannot take the lock, or waited 60 seconds for another one, changes nothing and says why. Without a registered stage no administrator is needed, except for the setup. An administrator's command takes the lock of the box then too, so it waits for a wipe that has deregistered the stage and still deletes. Only a missing right lets a command go on without that lock; any other failure to take it refuses. Every command on Windows also takes the profile's gate, `~/.ssh/.ragon-advisor.lock`, which needs no administrator. A wipe holds it to its end and leaves the empty file, so a command beside it waits 60 seconds or is refused, whatever rights either has.

The lock is held from the check that allows a change to the last local write, and never while the other box is asked or a model is downloaded. So setup checks its right to the lock, the registration and the pairing before it asks anything, lets go of the lock while it asks and downloads, and checks them again before it registers the stage. A removal, an unpairing and a wipe stop the stage and delete what they take away here under the same lock: no other setup can register or start a stage in between.

The locks are taken in one order: the lock of the primary's pin, the node's member lock, the known-hosts file, the box, on Windows the profile's gate, the profile (`link.lock`), and last the pairing's node lock. A removal holds only the member lock while the node is asked. A removal holds all it took from the check of the pairing to its last local write, so nobody saves a new pairing with that node in between. No command waits for the box or the gate with a file of the profile open, because Windows would then refuse the wipe that holds the box. After it waited for the profile, a command looks again whether a stage was registered or a wipe deleted the lock's file, and starts over if so.

The same rule holds when a primary removes a node from its cluster, and on the node that leaves. The stop comes first on both: while the stage does not stop, or nothing proves whose it is, the primary revokes nothing, and the leaving node keeps its pairing and the cluster's files; when the proof is missing, `ragon-admin advisor remove` has to run there first. The primary asks that node again every minute.

A native Windows node (`ragon node serve-job`) answers the requests `advisor-probe`, `advisor-key`, `advisor-status` and `advisor-record` only while a setup on it offers a half, and refuses them like any unknown request otherwise. Both node programs run one file of cases, `ragon-rs/vectors/advisor/node-requests.json`. A native node on a Mac, and one of an older release, refuse always. Setup looks at which program serves the paired keys of its own box and then asks the other box. When either is such a node, it says so in one sentence and fetches and starts nothing.

With `[features] advisor_windows_pair` on, each Windows box needs the other's key, so setup runs three times, each time as administrator: `ragon-admin advisor setup --half 0 --peer SECOND` on the first box, which offers its half and then ends because the second offers none yet; `ragon-admin advisor setup --half 1 --peer FIRST` on the second; and the first command again. Its commands `start`, `stop` and `restart` control the service. A `stop` with the switch off also ends the offer. When stage 1's box got a new address, `restart` on stage 0's box finds it.

The login of the paired nodes (`RagonJob`) and the service (`NT SERVICE\RagonAdvisor`) are accounts of their own and cannot read the profile of the person who ran the setup. What they need is in three folders in `RagonAdvisor` in the Windows folder. Setup sets who may open a folder before it writes in it, and refuses a folder that is a link or belongs to another account.

| Folder | Who besides administrators | What is in it |
| --- | --- | --- |
| `pair` | The paired login reads. The service changes `state.json` and nothing else. | The public pairing key, the tag of the peer's key, and how the stage is |
| `link` | The service reads. | The pair's private key, the peer's public key, and which engine program to start with its SHA-256 |
| `run` | The service writes. | The engine's log. Nothing reads it back |

The service is `ragon.exe node advisor-stage`, from the installed node. It starts `ragon-advisor-packed.exe` of the same node after it compared its SHA-256, hands it the switch in `RAGON_ADVISOR_WINDOWS_PAIR`, and writes what the engine says of itself to `state.json` every two seconds. A stop closes the engine's standard input, waits 10 seconds and then kills it; the service ends with exit code 0. An engine that ends unasked ends the service with the engine's exit code (75: not enough memory), which `sc.exe query RagonAdvisor` shows as the service-specific code. Nothing starts it again.

Stage 1 listens on port 7611, and setup allows that program on that port on private and domain networks. The two halves know each other by their pairing keys. Stage 0 looks its peer up by node id each time it starts. It serves the sessions of its own box on `127.0.0.1:8730`, one question at a time, and refuses one at once while the other half is away. As on Linux this port has no login: every program on the box can ask.

On Windows, `status` exits 0 only while the service runs, its stage serves, its id is the recorded one, the model files that setup recorded are there and the stage program is the recorded one. It reads the id before and after the service's state, so an answer never mixes two setups. When the registered stage is not proved to be this profile's, `status`, `start`, `stop`, `restart` and setup say so and leave it alone; `remove` removes it, and the setup can run again after that. `status` does not ask the other box: stage 0 knows from its link whether stage 1 is there.

The peer must be a node you paired (its key and pinned host key); the link between the two boxes is ssh limited to authenticated-encryption ciphers.

1. Pair the two boxes, if they are not paired.
2. Start setup from either interface. It measures the link, checks the free disk, downloads the model's weight files whole,
   verifies their hashes and converts this box's half. TODO(P-load report): conversion time (once); TODO(P-load report): load time.
3. Setup switches each box to text-only (no desktop) to free memory. At a terminal it asks once before that, and a no changes nothing. The
   change is reversible.
4. Half 1 stays loaded. Half 0 loads its layers for each question and frees them after the answer. While the Advisor is set up the two
   boxes serve it only; a command switches them back.

## Three Macs (`advisor_mac_chain`)

`[features] advisor_mac_chain = true` lets three paired machines hold one model, one stage each. It is off by default. While it is off, `setup` does not know `--machines`, no hook is registered for a recorded chain, and `status` asks no other machine; `remove` always works.

- `ragon-admin advisor setup --machines A B C`: the same line on each machine, the last one first. The machine finds its stage by its node id or host name. A machine that is not named stays an ordinary node, and nothing changes there.
- `dreamference/advisor/stage_layout.py` holds what differs between the pair and the chain: program, model, layers of each stage, repository and environment. Everything else is one rule for any number of stages.
- `state.json` lists the machines (`machines`; empty for a pair). `link.peers` holds the key of the stage before this one, for stage 0 of the next one. The middle stage also has `link.next`, the key of the stage behind it.
- A stage is healthy when its process runs, its files are whole and its record names the same program, model and split as the others. Stage 0 asks the two others for their records over the pairing's ssh. `status` names each stage and exits 1 while one is lost.
- A consult that fails shows “The advisor did not answer, so this session goes on without advice.” whatever `advisor_time_limit` says. A question the user skipped shows nothing.
- Setup on the machine of stage 0 exits 1 and names the stages while one of them does not answer. Its own stage stays set up.
- The program is `ragon-mac-stage`, and releases do not include it yet. Node and engine agreed on its options, exit codes and output in `tests/data/mac_stage_options.json`. The stand-in stages refuse what is not in it, and `tests/test_mac_stage_options.py` runs the node's own commands through the real program when it is on the PATH or named in `RAGON_MAC_STAGE_PROGRAM`. The model's files are not pinned in this build, so nothing is downloaded. A native Mac node does not answer the requests between the machines yet, so setup refuses there, as for a native Windows node.

`python3 scripts/advisor_answer_gate.py --prompts P --reference R --out NEW` runs on the machine of stage 0. It asks the 120 recorded questions and compares the tokens, gaps and digests of every answer. Exit 0: all are the same; 1: one differs; 2: not everything could be asked. `tests/test_advisor_answer_gate.py` runs it against three stand-in stages. Speed and memory are measured later, on the real machines.

## What an advisor machine does not run

An advisor machine needs no desktop session and runs nothing beside its half of the model: no normal model server on any port, no search, image search, speech-to-text, mail, embedding or text-to-speech service, and never the [code forge](forge.md). Updates, the watchdog and status go on. Setup stops them before the model loads and says so in one line. When a model server does not stop, or Docker does not say whether one runs (also because its client is missing, except on a Mac, where no model server is a container), setup loads nothing, names the command that stops it and puts everything back; a server that still runs keeps its memory-pressure guard. `ragon-admin server start` stops what runs all the same, then refuses and names `ragon-admin advisor remove`; a model set from the primary and the restart on the emergency page are refused too, and the primary offers the machine no first model. The model gate and the accounts service stay, because a primary signs its clients in there. `ragon-admin status` and `ragon-admin advisor status` show what is off. Containers are stopped, not removed, and the forge's data stays on the disk.

`ragon-admin advisor remove` starts exactly what ran before and sets the desktop back for the next boot, and so does the end of the pairing. A setup that fails or is cut off, by Ctrl-C, a dropped session or a terminate signal, starts it again too; after one that was killed, `ragon-admin advisor remove` does, and `ragon-admin advisor status` says so. When the advisor's engine does not stop, its memory is not free: then the setup stays on record, nothing is started, and `ragon-admin advisor remove` is the way back. The model server comes back through `ragon-admin server start --port <port>` in the background, with the configured model and options; its output goes to `~/.local/share/dreamference/logs/emergency-restart.log`. A service that does not start is tried again at the next `ragon-admin server start`. A model server stays on record until a `ragon-admin server start --port <port>` saw it answer, or `ragon-admin server remove --port <port>` removed it; a start for another port leaves it there. This follows from the setup; there is no switch for it. A single machine that serves a whole advisor model is no half of a pair and keeps its services. A Windows half, which is not released yet, does not stop its Windows services or its model server.

**The states of such a machine, and who brings it on.** One rule holds for all of them: what is unknown is refused, and nothing is forgotten before its successor runs. The tests are in `tests/test_advisor_serve_only.py`, those marked PSI in `tests/test_psi_guard_unit.py`.

| State | Who brings it on | When that is cut off or fails |
| --- | --- | --- |
| Server starting, its container is not there yet | `server start`, which holds the advisor's lock until the container exists. A setup waits for it and then stops it: `test_a_setup_waits_until_a_server_start_has_its_container_and_stops_it`. A start that finds the lock busy for 60 seconds refuses: `test_a_launch_that_waits_too_long_refuses_and_creates_nothing` | Whatever runs keeps its guard, also the server of another port: `test_a_launch_that_was_cut_off_leaves_what_runs_its_guard`, `test_a_launch_that_is_cut_off_gives_the_guard_back_to_the_server_that_runs`. A server on record stays there: `test_a_replacement_that_failed_after_the_old_container_was_gone_is_tried_again` |
| Server up | Setup writes it down, then stops it. Without an answer from Docker it loads nothing: `test_a_setup_without_the_docker_client_loads_nothing` | The server runs on with its guard: `test_remove_guards_the_model_server_that_a_killed_setup_had_not_stopped_yet` |
| Server stopping | The setup or `server stop`. The guard goes only when Docker says that no model server runs: `test_a_setup_guards_every_server_until_the_last_one_stopped`, and no other command starts one: `test_a_stop_leaves_the_guard_of_a_server_that_another_command_starts` | The guard stays: `test_a_server_stop_that_does_not_finish_leaves_the_guard`, `test_the_guard_stays_when_docker_does_not_say_what_runs`. A guard is replaced in place: PSI `test_a_start_that_is_cut_off_leaves_a_unit_for_the_next_boot`. A stop that Docker has not confirmed stays on record as stopping, and whoever starts the services again waits for its end first: `test_a_service_whose_stop_did_not_end_in_time_stays_on_record`, `test_a_server_whose_stop_ends_later_is_started_by_the_next_remove` |
| Server stopped, on record | The setup goes on to load the half. A server start that it overtook refuses: `test_a_server_start_that_a_setup_overtook_starts_no_model_server` | `advisor status` names `advisor remove`, and that starts the server: `test_after_a_setup_that_was_killed_remove_brings_the_model_server_back` |
| Half loading | The setup, which holds the lock until the half listens. A server start refuses: `test_a_launch_on_a_machine_with_a_half_removes_and_creates_nothing` | The undo starts the server again: `test_a_failed_setup_after_one_that_was_killed_brings_the_model_server_back`. An earlier half loads again only when no server runs: `test_a_failed_second_setup_loads_no_half_beside_a_model_server` |
| Half up | `advisor remove` or the end of the pairing. Until then the gate stays, whatever becomes of the model server: `test_the_gate_of_an_advisor_machine_outlives_its_model_server`, `test_a_load_that_fails_after_a_setup_took_over_leaves_the_gate`. A refused start stops nothing once the half is gone: `test_a_late_refusal_leaves_the_server_that_a_removal_brought_back` | An engine that does not stop keeps the setup on record, and no server starts: `test_an_engine_that_does_not_stop_keeps_the_record_and_starts_no_server` |
| Removal: the half is gone, the server is on record and loads | The `server start` that the removal began, by the path of this node's own program: `test_the_model_server_comes_back_with_the_program_beside_the_interpreter`. It takes the server off the record once that answers: `test_a_server_that_answers_no_more_stays_on_record` | `advisor status` names the server, and `advisor remove` starts it again: `test_status_after_a_remove_that_was_cut_off_names_the_way_back`, `test_a_server_that_never_answered_stays_on_record`. `server remove` forgets a server only when Docker has removed it: `test_a_server_that_docker_does_not_remove_stays_on_record` |
| The record cannot be read, or names a peer and no half: `test_an_installed_record_without_its_half_admits_no_model_server` | `advisor remove` or a new setup, each of which says that nobody knows what was stopped: `test_a_setup_over_a_record_that_cannot_be_read_says_what_is_lost` | No model server starts, and nothing else writes over the record: `test_a_record_that_cannot_be_read_admits_no_model_server`. A setup that fails starts again what it stopped: `test_a_failed_setup_over_a_record_that_cannot_be_read_starts_again_what_it_stopped` |

The text-only mode takes effect at the next boot. To end a desktop session that runs now, without a reboot, run `sudo systemctl isolate multi-user.target`; this closes every program in it. `ragon-admin advisor text-only off` brings the desktop back at the next boot. Ragon changes the boot target only, never the display manager.

## In a session

A session asks the Advisor when `ragon-admin advisor setup` has run on its own box, or when the cluster of its primary has one. Without either it continues silently, also when another node advertises an Advisor.

**Through the primary** (`dreamference/advisor/advisor_link_server.py`, `dreamference/node/group_endpoint/advisor_pool.py`, `ragon-rs/src/advise/door.rs`; FRONTDOOR R34, #1122): the clients of a cluster never connect to an advisor machine and hold no credential of it.

- Half 0's HTTP front opens a second port, 18930, as soon as its machine holds a certificate of a cluster. It takes the certificate of that cluster's primary and no other, and shares the generator and the one-question lock with 127.0.0.1:8730. The model gate's own port cannot carry this, because an advisor machine runs no model server.
- The primary's node check, each minute, looks for that port on every paired machine and keeps the advisors in `frontdoor-nodes.json` under `advisors`, apart from the coder's nodes. Neither half gets a coder request or a first model. An advisor that is silent stays listed; one whose port is closed goes.
- The primary's gate signs the client in as for any request and then answers `/ragon/v1/advisor/v1/models` and `/ragon/v1/advisor/v1/chat/completions`. Without an advisor both say 404 (`no_advisor`); with one that does not answer, 502 at once. `/ragon/v1/info` has `"advisor": true` only while one is listed.
- When a session starts on a box without a setup of its own, the launcher asks `/ragon/v1/info` once and hands the hooks `RAGON_ADVISOR_DOOR` (the gate) and `RAGON_ADVISOR_DOOR_NODE` (the primary's id). It clears both first, and the certificate always comes from this computer's own pin of that primary. An advisor that is added later counts from the next session.
- At `/airgapped on` every address of the gate has to be of this machine or its local network.

The launcher registers the `PostToolUse` and `Stop` hooks when a session starts, from the recorded setup or the primary's answer. A session start never searches the network. With neither, with a setup that does not verify, on half 1's box outside a cluster (it has no address to ask) or with `advisor.level` off, it registers none and removes those of an earlier session.

A hook looks at the network only when its event asks for a consult, and not at all for the Advisor of this box (its address is on 127.0.0.1, so half 0). When the setup records another box, the paired node that resolves then must have the recorded address and certificate; otherwise nothing is sent.

`ragon advise --status` looks for the advisor node, first match wins: the paired node named by `advisor.node` in the Dreamference config (`RAGON_ADVISOR_NODE` wins over it), the node used last time, then a paired node that advertises `advisor=1`. An unpaired node found on the network is only suggested for pairing. A name several paired nodes share means the one of them that advertises the advisor; when that is not exactly one, no node is asked and `ragon advise --status` says why. When two of these searches overlap, the older one never replaces what the newer one found. An Advisor set up on this box comes before all of these.

A session belongs to the pairing it started under. After this box is set up with another peer, sessions that are already open stop asking; new ones use the new pairing.

- `advisor.level` in the Dreamference config, or `RAGON_ADVISOR_LEVEL` for one session, is `auto` (default: consult when the same command still fails after two fix attempts, and before the session stops), `verdict` (before it stops only) or `off`. Case does not matter, a blank value counts as not set, and any other value means `auto`. A repository's own `dreamference.toml` can lower the user's level, never raise it; a key it does not set comes from the user's file.
- `ragon advise --status` shows the node found, the level and whether a session on this box asks it (at `/airgapped on` it searches no network and shows the remembered node); `ragon advise "<question>"` asks once about the current directory.
- The `ragon advise --hook PostToolUse` and `Stop` session hooks exit 0 when a consult fails. A question too long to send is not sent, and the session shows “advisor packet exceeds the size limit” with any setting. By default they otherwise continue silently and wait up to 3 minutes for an interactive completion or 20 minutes for a background completion. Set `advisor_time_limit = true` under `[features]` in the Dreamference config to give either kind of consult 90 seconds in total, including the probe and any retry. If the pair is unavailable, refuses, or misses the deadline, the session shows “The advisor did not answer. Continuing without advice.”
- Set `advisor_short_context = true` under `[features]` in the Dreamference config to send only the current task, the last steps and the question, in at most 4096 bytes. The question is never cut: one that does not fit is not sent, and the session says so. It is off by default, and the full packet is then unchanged.
- Set `advisor_effort_rule = true` under `[features]` in the Dreamference config to ask short lookup questions, such as “Where is the retry limit defined?”, at low reasoning effort. Every other question, and every question while the switch is off (the default), is asked at high effort.
- Set `advisor_stream = true` under `[features]` in the Dreamference config to see the advice as the pair hands it over, in the terminal and in the desktop and web windows of the session. Skipping the question stops the work of both boxes, and an answer that breaks off shows “the advisor did not answer”. An answer in the wrong form is asked for once more, within the same time limit, and starts on a new line. A terminal that has no room for the text for a moment gets the rest when it has; one that takes no more text by the time limit ends `ragon advise` with an error. After a skip or the time limit `ragon advise` starts no further text of the answer and ends at once with status 1; the one text that the system was already writing may still appear, whole or cut off. This holds for the last text too; a skip after it is written comes too late, and the answer counts. It is off by default, and the answer then appears when it is whole.
- `ragon node use <node>` warns before a coding session starts on the advisor node: it slows every consult, but the session still runs.

## Limits

- Text only. Images are a later release.
- One conversation at a time first. Context: TODO(P-speed report): context length supported at launch.
- Interactive wait: Ragon waits for a limited time, then continues alone. While a session in the terminal waits, its status line begins with “Alt+S to skip”, and Alt+S ends the wait at once: Ragon goes on without the advice. When other hooks run at the same time the line reads “Running hooks”, and Alt+S works there too. With `advisor_stream` on, the advice takes the place of the line as it arrives, and Alt+S still ends the wait. On a Mac the terminal must send Option as Alt, as for Alt+, and Alt+. (the reasoning effort). A session on another machine (`--remote`) does not show the key, because the wait is there. The desktop and web windows have no skip key.
  TODO(P-speed report): the wait limit as shipped (planned: a few minutes).
- Night Shift: a capped amount of advisor time per failed task. TODO(P-load report): the cap as shipped.
- Advice that is followed and still fails gets one more round; then Ragon stops and tells the user. After a pass the count starts again. A run that was started before the last answer about its command never counts for a later round, whatever happened in between: a pass, an answer about another command, a resumed session or an update of Ragon.
- When the pair is busy, the next asker waits with a shown position; interactive asks go before background ones.
- If the link drops, the answer fails cleanly, Ragon is never blocked, and the pair reconnects by itself.
- Speed: TODO(P-speed report): tokens per second as measured on our own pair. No figure is claimed before that
  report, and none is compared with a public result unless we ran the same test ourselves (D-claims).
- Preview: if the speed bar is not met by the release, the Advisor ships as Preview. It is ON by default: once `ragon-admin advisor setup` has run (it fetches the model; nothing is fetched before), every session uses it with no further switch, and `ragon-admin advisor setup` and `status` say "Preview". It may be slow; remove it any time with `ragon-admin advisor remove`. The release does not wait for it. The app's Advisor line carries the same label.

## 0.9.11 security review

AD1 remains open after #1318. The advisor accepts cleartext HTTP only on a
literal loopback address and uses a pinned CA for HTTPS. The release gate still
requires both manual and hook consultations to honor the parent session’s
air-gap policy. Re-review also needs evidence that the launcher selects the
paired endpoint and its pin together and that the staged engine runs in its
intended sandbox.
