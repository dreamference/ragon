# Advisor

This page has the Advisor's structure, what it needs and its limits, and the speeds measured on two DGX Spark. Each speed
names the form of the pair it was measured on: 16-bit or 8-bit weights, drafts on or off.

## What it is

The Advisor is a second, larger model that Ragon asks for advice after a failure. Two boxes hold one model
between them, one half on each, and answer the same API as a normal node. It starts as a first-version
service: advice after a failure, from the summary, the patch and the test output Ragon sends.

- When Ragon asks: on request with `/advisor <question>`, and by itself when the same test still fails after
  two fix attempts. Night Shift also gives a failed task advice and a retry.
- What the user sees: a short "Advisor" line in the session (when it was asked, what it said). Advice is shown
  in a few lines and Ragon then applies it. `ragon advise --status` looks for the advisor and says what it finds.
- What stays local: every call is recorded on the machine only (when, how long, whether the retry passed).
  Nothing leaves the machine. Advice that led to a pass is kept on the node, per project.

## What you need

- Two paired nodes of the first supported kind (a network pair of Spark-class boxes). Later kinds are not
  covered here.
- The two boxes are paired through the existing node pairing and keys. The link between them is always encrypted.
- Disk: about 204 GB free on each box. Weight files are downloaded whole, and every weight file of the pinned release holds tensors of both halves, so each box downloads and keeps all of them. Setup prints the exact size, counts only the files that are still missing, and refuses before the download when the disk has no room for them. A Windows box needs about 100 GB instead, see [the packed halves](#the-packed-halves-of-a-windows-pair).
- Memory: the Advisor may use nearly all of each box's memory while it is loaded. What must be free on a box before its half
  loads is listed for each form in the paragraph on memory under 8-bit weights (`advisor_8bit_weights`). A running stage
  leaves 8,192 MiB free, and the step of Ragon that gives memory back before a start reads no further below 16,384 MiB
  available (`AVAILABLE_FLOOR` in `dreamference/advisor/start_memory.py`).
- A link that setup measures. Wi-Fi is allowed, and setup refuses a link that is too slow: one whose round trip to the other
  box's ssh port is above 30 ms, or whose throughput is below 300 Mbit/s (`MAX_RTT_MS` and `MIN_MBIT_S` in
  `dreamference/advisor/link.py`). The round trip is the fastest of three connections to that port, and the throughput is
  64 MiB sent over the pair's ssh (`SshLinkProbe`).
- The model comes from Hugging Face (a public 4-bit checkpoint), is verified by hash, and is converted on the box.

## Setup

Setup is both a `ragon-admin` command and a page in Admin.

- `ragon-admin advisor setup --half {0,1} --peer NAME [--keep-desktop]`: which half of the model this box runs, and the other box's name. Without `--keep-desktop` the box goes text-only.
- `ragon-admin advisor status`: the pair's state (exit 3 when it is not set up).
- `ragon-admin advisor text-only {on,off}`: switch the desktop off or back on.
- `ragon-admin advisor remove [--purge]`: remove the Advisor; the model stays on disk unless `--purge` is given. When some of it could not be deleted, as Windows refuses for a file that a program has open, it names the folder and exits 1; the same command can be repeated. Only a real folder is emptied: a link or a file that has the model folder's name is kept and named. At its end the command names every entry that stays, or says which folder could not be read.

Setup needs the Advisor's engine program, `ragon-glm53-pair`, of the installed release. It is never looked for on the PATH, where one of any release could stand: setup, status and every start take `bin/ragon-glm53-pair` of Ragon's own folder (`~/.local/share/dreamference/ragon`, or `RAGON_INSTALL_DIR` when that is set for `ragon-admin` too), and on a node that keeps two versions the one that `ragon-rescue --which` names. A build of your own goes there by hand. A release carries it as `ragon-glm53-pair-aarch64-unknown-linux-gnu.gz`; `install.sh --role node` and `ragon update` install it beside `ragon` on a DGX Spark node and on nothing else, and take it away again when the installed release has none, so it never belongs to another release than its `ragon`. On a node that is on the latest version already, `ragon update` compares its bytes with the release's, because two candidates can have one version number. The updater of 0.9.11 does not know the file: such a node gets it at the second `ragon update` or from the installer. How the file is built and pinned: [release-runbook.md](release-runbook.md#the-dgx-spark-advisors-program). Without it, setup says that the Advisor is not available on this box and changes nothing, and status says the same.

Before every stage process, on either box, Ragon ends a leftover raise of the kernel's low watermark above 512 MiB, reads `/proc/sys/vm/lowmem_reserve_ratio` once (twice at most, never while a raise is up) when the kernel's fixed reserve still keeps more than 512 MiB of a raise that is over, which makes the kernel work the reserve out anew, and drops the normal model's weight files from the file cache, without root and without changing a setting; `engine.log` says what was given back.

Setup reports success only once the half it started listens on its own port. On Linux it does not wait for the other box: `status` tells whether the pair answers. On Windows the setup of half 0 does: its stage looks for the other box on the network before it loads anything, and setup fails when it was not found within a minute. The setup of half 1 waits for no other box. If a step fails, or setup is interrupted, the downloaded model is kept. On Linux and macOS the boot target, the pairing files and an earlier setup are then put back. On Windows an earlier setup is not: it still counts when setup ended before its first change, and otherwise nothing is set up on that box until a setup succeeds (see the table below). The engine's process waits until its number is recorded, so a setup that dies at any moment leaves nothing running that `remove` cannot stop. If `remove --purge` deletes the model while a setup is still downloading it, that setup fails and starts nothing. It then deletes the file that it had open, which Windows does not let the purge delete, so the purge need not be repeated for it. A setup deletes only what it created itself. It checks an entry where nobody can exchange it any more, and says what it had to leave. If the model folder or a file in it is exchanged while a setup runs, that setup fails with "the model files were deleted or changed" and starts nothing. The message names the model folder.

Setup and `remove` end with the complete list of what stays in the Advisor's folder and, on Windows, in the folder of the box. A folder that the system does not let them list is named with the system's reason, as "What stays in … is not known". An entry that the system does not let them look at is named as "it could not be read" with the reason, and the list goes on; one that is gone by then is left out. Characters in a name that a terminal cannot show are written out. Of a setup's own folder (`.setup-…`) they say what was read: empty, not empty, a file, a link, or that its contents could not be read. Only an empty `.setup-private` that no other account can change is said to be used again. A file at the name `model-purges` that is not the record is told as that. After a purge these are `state.json`, the lock's file `link.lock`, on Linux and macOS the empty `.setup-private`, and `model-purges`. The last one is the record of the purges, a number for each. It is never deleted: a setup downloads for hours without a lock, so a purge cannot know whether one still runs, and without the record that setup would not notice that its model was deleted.

`remove`, unpairing and a new setup stop an answer that is being computed and return after its memory is free; an engine that does not stop is reported as an error.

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

While a Windows stage is registered, every command that compares or changes it holds one lock for the whole box, in a folder that only administrators can write (`RagonAdvisor` in the Windows folder). So these commands need an administrator then, and so does removing a pairing. A command that cannot take the lock, or waited 60 seconds for another one, changes nothing and says why. Without a registered stage no administrator is needed, except for the setup. An administrator's command takes the lock of the box then too, if an earlier setup has made its file, so it waits for a wipe that has deregistered the stage and still deletes. Only a setup makes the folder and that file: a `server start` or `server stop` on a machine that never had a stage leaves neither behind (`test_a_model_server_leaves_the_box_folder_of_a_windows_machine_without_the_advisor`). Only a missing right or a missing file lets a command go on without that lock; any other failure to take it refuses. Every command on Windows also takes the profile's gate, `~/.ssh/.ragon-advisor.lock`, which needs no administrator. A wipe holds it to its end and leaves the empty file, so a command beside it waits 60 seconds or is refused, whatever rights either has.

The lock is held from the check that allows a change to the last local write, and never while the other box is asked or a model is downloaded. Taking it makes that folder, if it is not there, and closes it to everybody else. So setup first checks the registration, the programs, the pairing and the model folder's access list without the lock, and a refusal then leaves the box as it was. It takes the lock and checks them again before it asks anything, lets go of the lock while it asks and downloads, and checks them again before it registers the stage. A removal, an unpairing and a wipe stop the stage and delete what they take away here under the same lock: no other setup can register or start a stage in between.

The locks are taken in one order: the lock of the primary's pin, the node's member lock, the known-hosts file, the box, on Windows the profile's gate, the profile (`link.lock`), and last the pairing's node lock. A removal holds only the member lock while the node is asked. A removal holds all it took from the check of the pairing to its last local write, so nobody saves a new pairing with that node in between. No command waits for the box or the gate with a file of the profile open, because Windows would then refuse the wipe that holds the box. After it waited for the profile, a command looks again whether a stage was registered or a wipe deleted the lock's file, and starts over if so.

The same rule holds when a primary removes a node from its cluster, and on the node that leaves. The stop comes first on both: while the stage does not stop, or nothing proves whose it is, the primary revokes nothing, and the leaving node keeps its pairing and the cluster's files; when the proof is missing, `ragon-admin advisor remove` has to run there first. The primary asks that node again every minute.

A native Windows node (`ragon node serve-job`) answers the requests `advisor-probe`, `advisor-key`, `advisor-status` and `advisor-record` only while a setup on it offers a half, and refuses them like any unknown request otherwise. Both node programs run one file of cases, `ragon-rs/vectors/advisor/node-requests.json`. A native node on a Mac, and one of an older release, refuse always. Setup looks at which program serves the paired keys of its own box and then asks the other box. When either is such a node, it says so in one sentence and fetches and starts nothing.

With `[features] advisor_windows_pair` on, each Windows box needs the other's key, so setup runs three times, each time as administrator: `ragon-admin advisor setup --half 0 --peer SECOND` on the first box, which offers its half and then ends because the second offers none yet; `ragon-admin advisor setup --half 1 --peer FIRST` on the second; and the first command again. Its commands `start`, `stop` and `restart` control the service. A `stop` with the switch off also ends the offer. When stage 1's box got a new address, `restart` on stage 0's box finds it.

The login of the paired nodes (`RagonJob`) and the service (`NT SERVICE\RagonAdvisor`) are accounts of their own and cannot read the profile of the person who ran the setup. What they need is in three folders in `RagonAdvisor` in the Windows folder. Setup sets who may open a folder before it writes in it, and refuses a folder that is a link or belongs to another account. The service's account exists only while the service is registered. So setup makes its offer first, then registers the service, and only then gives its account rights: on the model, on `link` and `run`, and on `state.json`. A setup that is run again does the same without the registration, which repairs one that was cut off after it. When the registration fails, setup takes back the offer and its record and keeps the model. The access to the model folder is two more lines in its access list (`windows_access_list.py`): `0x120081` and `0x1200a8`, which together allow exactly what read and execute (`0x1200a9`) allows. Windows keeps only one of two equal lines, and the usual tools write `0x1200a9`, `0x120089` (read) or `0x1200a0` (execute), so no line of theirs is equal to one of setup's. The two lines are the mark that a removal goes by, not a proof of who wrote them, and no record is kept. Setup writes both in one change, also when another line allows the account the same, and changes nothing when both are there. When it finds one of them without the other, that line is not as setup leaves it: somebody else wrote it, or a tool joined its partner into another line. Setup then refuses before it changes anything on the box, looks again before it registers the service and once more when it writes the lines, and names the folder, the `icacls` command that shows the line and the one that takes away all that the service is allowed there. A removal deletes the service first and takes these two away, in one change, only after Windows has confirmed that the service is gone. When the deletion fails, the service keeps its access, because it can be started again, and the removal says so. A removal that ended in between is completed by the next one, which finds the service gone and the two lines still there. Every other line stays. One limit remains: what somebody writes by hand after the setup and is equal to setup's lines cannot be told apart from them and goes with them, because Windows keeps only one of two equal lines; so does a complete pair that was there before. These lines name only the service's own account. The undo of a failed registration changes nothing on the model folder, because setup grants the access only after the registration. Lines of an earlier setup whose service somebody deleted stay then too, until `ragon-admin advisor remove`. So a removal that was cut off can be repeated, and a folder that took the model folder's place keeps its other lines. When the two are not both there, for example because a tool joined them into one, nothing is taken. When a line stays that allows the account something, the removal names the folder. The registered service names the model folder, so a removal works from every profile. After somebody else deleted the service, only the profile that ran the setup knows the folder; a removal in another profile then says so. When setup or `start` closes one of its own folders again, every line that denies something there stays, also one with a condition or for one property, and all that allows something is replaced. A line of a kind that setup does not know ends the command before that list is changed.

| Folder | Who besides administrators | What is in it |
| --- | --- | --- |
| `pair` | The paired login reads. The service changes `state.json` and nothing else. | The public pairing key, the tag of the peer's key, and how the stage is |
| `link` | The service reads. | The pair's private key, the peer's public key, and which engine program to start with its SHA-256 |
| `run` | The service writes. | The engine's log. Nothing reads it back |

The service is `ragon.exe node advisor-stage`, from the installed node. It starts `ragon-advisor-packed.exe` of the same node after it compared its SHA-256, hands it the switch in `RAGON_ADVISOR_WINDOWS_PAIR`, and writes what the engine says of itself to `state.json` every two seconds, with its half, the build, the model's manifest, the split, which start of the service it is (its process id and that process's creation time) and how long the machine has been on (`GetTickCount64`, in milliseconds). A stop closes the engine's standard input, waits 10 seconds and then kills it; the service ends with exit code 0. An engine that ends unasked ends the service with the engine's exit code (75: not enough memory), which `sc.exe query RagonAdvisor` shows as the service-specific code. Nothing starts it again.

Setup waits until the service says that its half is loaded, at most 15 minutes, and holds the model folder and its files until then. After that it checks the model once more. A stage that runs already is started again when setup had to download a file, because it may have read the damaged one.

Only a report that is whole, not older than ten seconds and of this very stage counts: state, reason and time come from one reading of `state.json`, and the half, the program, the model and the split must be those that setup recorded. The report also names the instance that wrote it: the number of the service's process and the time it began, which are new for each start. After each reading setup asks Windows which process runs the service, and only the report of that one counts, so the last words of a service that ended prove nothing about the next one. `status` has the same rule. A `ragon.exe` that is older than this rule writes no instance: setup then says that there was no whole and current report, and the node has to be updated. A half-written report is read again.

From before the first change until all of that is proved, the record says that nothing is set up, so a setup that is killed leaves no other word. The first change of a setup over an earlier one is a new offer to the peer, the download of a missing or damaged file, or else the stop of the running stage. A setup that ends before it, for example because the link is too slow, leaves the earlier one as it was. One that ends in the download or because the peer does not answer after it lets the earlier stage run on, but it counts no more, and the next setup starts it again. Every end after that stops the stage, keeps its registration for the next setup, and exits 1. Setup then says that the registration keeps the model server off, and names the next setup and `ragon-admin advisor remove` as the two ways on. After each of them `status` says "The setup of this stage did not finish", and `start` asks for the setup:

| How it ends | What setup says |
| --- | --- |
| The service manager refuses the stop of the earlier stage or the start, or accepts it and then fails or does not answer | "Could not stop" or "Could not start Windows service RagonAdvisor" |
| Setup is interrupted, from the stop of the earlier stage on | "it was interrupted" |
| The stage ends, or has not loaded within 15 minutes | "the stage did not load the model", with the stage's reason |
| Half 0 did not find its peer on the network for a minute | the same, with "was not found on the network" |
| There was no whole and current report in that time | the same, with "its service left no whole and current report" |
| The service is gone after a good report | "the stage said that it had loaded the model, but its service does not run any more" |
| The model changed meanwhile | "the model files were deleted or changed" |

When the stage does not stop, setup says that it still runs, or that this is not known, and names `remove`. A stage that another setup registered meanwhile is left alone.

Stage 1 listens on port 7611, and setup allows that program on that port on private and domain networks. The two halves know each other by their pairing keys. Stage 0 looks its peer up by node id each time it starts. It serves the sessions of its own box on `127.0.0.1:8730`, one question at a time, and refuses one at once while the other half is away. As on Linux this port has no login: every program on the box can ask.

On Windows, `status` exits 0 only while the service runs, its stage serves, its id is the recorded one, the model files that setup recorded are there and the stage program is the recorded one. It believes `state.json` only when the file names the installed half, build, manifest and split, names the start that Windows reports for the running service, and is at most 10 seconds old by the time that the machine has been on. A process id that is used again and a corrected wall clock change nothing in that. A service that runs is `starting` until its first writing, and `not known`, with the reason, when the file cannot be read, is older, or names something else; both exit 1. `status` reads the id and the start before and after the file. When one of them changed, it begins again once, and after a second change it says that the stage was restarted or replaced meanwhile and exits 1. When the registered stage is not proved to be this profile's, `status`, `start`, `stop`, `restart` and setup say so and leave it alone; `remove` removes it, and the setup can run again after that. `status` does not ask the other box: stage 0 knows from its link whether stage 1 is there.

The peer must be a node you paired (its key and pinned host key); the link between the two boxes is ssh limited to authenticated-encryption ciphers.

1. Pair the two boxes, if they are not paired.
2. Start setup from either interface. It measures the link, checks the free disk, downloads the model's weight files whole,
   verifies their hashes and converts this box's half. Setup then waits up to 15 minutes for the half to listen
   (`START_WAIT_S` in `dreamference/advisor/process_engine.py`).
3. Setup switches each box to text-only (no desktop) to free memory. At a terminal it asks once before that, and a no changes nothing. The
   change is reversible.
4. Half 1 stays loaded. Half 0 loads its layers for each question and frees them after the answer. While the Advisor is set up the two
   boxes serve it only; a command switches them back.

## Drafts (`advisor_drafts`)

The pair of two DGX Spark guesses three tokens a step with the model's own draft layer and checks them together. This is the default (`DRAFTS_ON` in `dreamference/advisor/env.py`). To run without drafts set `[features] advisor_drafts = false` in the Dreamference config of both boxes. On the real pair it gave 16.74 against 9.28 tokens a second, with 120 of 120 answers equal.

- To change it, set the switch on both boxes, then run `ragon-admin advisor setup` again on both. Setup writes the count (`StageLayout.drafts`) into the state file, and every start of a stage reads it there. So a pair that runs, an update and a setup that is undone keep the drafts they had, whatever the switch says meanwhile; `status` says when the two differ. Nothing starts a stage by itself after a restart of the box: that takes a setup, which reads the switch.
- Each half's record names its drafts, so a pair with drafts on one half only is not healthy, and `status` on either box says which half has them. The engine itself would accept such a pair and answer without drafts, so the two never connect: a half 1 with drafts listens on port 7612, one without on port 7611 (with 8-bit weights 7614 and 7613), and half 0 asks the port of its own setup. For every question, and again right before its stage starts, a front with drafts asks the stage at that port whether it is there (milliseconds; it answers without leaving its work). If it is not, the question is refused with status 503 before a stage starts, whole and streamed answers alike, with the text of `status` when the other half's record says that the drafts differ. When the other half is set up anew after that check, stage 0 finds nobody at its port. It waits for a half there, up to the engine's 15 minutes, and ends; the question then gets the same 503.
- A front without drafts asks the stage at its port once for every question, before its own stage starts. When that stage replies, the question goes on. When it is silent, the front asks for the other half's record (each of the two looks takes at most 2 seconds). A record that differs refuses the question with status 503 and the text of `status`, before a stage starts and before the headers of a stream, also for the first question after half 1 was set up anew. Nothing is remembered, so a half that was set up again with the same settings is taken at once. Without a record nothing is refused: the stage starts and a stream has its headers before the load. So a half 1 that comes back while stage 0 loads still answers. A half 1 that is set up differently only after the check, or one whose record cannot be had, leaves stage 0 without anybody at port 7611 after its load. It waits up to the engine's 15 minutes, as it does for a half 1 that is down. Then a whole answer gets status 503, and a stream ends without an answer and without `[DONE]`. `status` on either box says that the drafts differ. A half without drafts sends the same record as before.
- Setup refuses, before it changes anything, an engine program whose `--help` does not name `--draft`, and before it starts anything a model without the draft layer (the layer behind the last one).
- The engine program judges the memory: it refuses before it loads anything, and drafts leave its floor of 8,192 MiB as it is. They take about 6,000 MiB more on half 1 and 250 MiB on half 0. Half 1 loads in setup, so it is refused there. Half 0 loads for each question, so setup starts its stage program with one short question and stops it at its line `stage 0: plans ...`: the program writes that line once it has found the memory, before it opens the weights or dials half 1 (`DraftAdmission`). So this loads nothing and needs no half 1. The front opens only after that, so no question starts a second stage beside it. A refusal on either half ends the setup and puts an earlier one back; that one is started without being judged again.
- Memory can become short after setup. Then a pair with drafts refuses the question with status 503, `error` and the reason `low_memory`, whole or streamed: the headers of a stream leave only when the stage has produced its first token. The refusal says how to go on without drafts; nothing is tried again without them. Without drafts a whole answer gets status 503 with the program's exit code, and a stream ends without `[DONE]`.
- Three Macs and Windows have no drafts. With the switch on, setup and `status` say so there.

## 8-bit weights (`advisor_8bit_weights`)

The pair of two DGX Spark holds at 8 bits the weights that the checkpoint has at 16 (`--weights w8` of the stage program). This is the default (`EIGHT_BIT_ON` in `dreamference/advisor/env.py`). For 16-bit weights set `[features] advisor_8bit_weights = false` in the Dreamference config of both boxes. The switch is independent of `advisor_drafts`: all four combinations work.

**What it gives.** Answers are written faster: 22.5 tokens a second with drafts (the median of 15 answers to five code prompts, 512 tokens each). An earlier build measured both forms on these prompts: 22.56 against 17.57. A stage also takes 2.6 to 3 GiB less memory.

**What it costs.** Prompts are read about 1.8 times more slowly. Whoever asks long questions and wants short answers is faster with 16-bit weights. Measured on two DGX Spark with drafts (tracker #10); reading times are medians of ten questions, whole answers are one question per length:

| Prompt | Reading, 16-bit | Reading, 8-bit | Whole answer, 16-bit | Whole answer, 8-bit | 8-bit is faster from an answer of |
|---|---|---|---|---|---|
| 10,000 tokens | 29.0 s | 52.4 s | 146.2 s | 168.4 s | 1,951 tokens |
| 16,000 tokens | 46.2 s | 82.9 s | 155.9 s | 192.5 s | 2,283 tokens |
| 24,000 tokens | 69.0 s | 123.5 s | 182.8 s | 234.6 s | 4,550 tokens |
| 32,000 tokens | 92.3 s | 164.6 s | 203.8 s | 276.0 s | 6,974 tokens |
| 40,000 tokens | 115.8 s | 205.9 s | 227.9 s | 315.7 s | 7,193 tokens |

So 8 bits pay off for long answers after short prompts. The last column is calculated from the reading and writing speeds.

**The answers** are not token for token those of 16-bit weights, and they are as good: of 200 questions, 50 of them with 10,000 to 40,000 tokens, each form got 172 right, and each won 9 that the other lost. An earlier night of 385 pairs with short prompts found no loss either (344 right against 348, p = 0.27). Tool calls were not part of either run.

**The rules are those of drafts.**

- To change it, set the switch on both boxes, then run `ragon-admin advisor setup` again on both. Setup writes the choice into the state file (`weights`: `"w8"`), and every start of a stage reads it there. A state file without `weights` means 16-bit: with the switch off it is the file of before there was a choice. So a pair from before 8 bits became the default stays at 16 until its setup runs again on both boxes. So an update and a setup that is undone keep what a pair has, whatever the switch or its default says meanwhile, and `status` says when they differ.
- A Ragon from before this setting does not know the other ports. After going back to one, a pair with 8-bit weights shows as not answering until the setup has run again on both boxes; it then has 16-bit weights.
- Each half's record names its weights when they are 8-bit. A pair whose halves differ is not healthy, and `status` on either box says which half has which. Each of the four combinations has its own port for the stage link: 7611, and 1 more with drafts and 2 more with 8-bit weights. So halves that differ never connect. A front with 8-bit weights asks for the other half before every question, as one with drafts does, and refuses with status 503 and the text of `status`. A front with neither asks for the other half before every question too, and refuses in the same words when the other half's record differs (see the drafts).
- The engine refuses such a pair by itself too, unlike one that differs in drafts: the link's `HELLO` names the weights, so stage 0 never comes up and ends with exit code 3 after its 15 minutes, without an answer (`test_weight_form` in the engine's `tests/tools/advisor_pair_cli.py`).
- Setup refuses, before it changes anything, an engine program whose `--help` does not name `--weights` with `w8`.
- Macs and Windows do not have it, also before a first setup. With the switch on, setup and `status` say so there.

**Memory.** The engine program judges it, as for drafts, by the weights it is started with. This is what must be free (MiB of `MemAvailable`) before a stage loads, with a cut at layer 24, chunks of 512 and 65,536 tokens of context. The higher figure is for a box whose file cache is empty.

| Weights | Drafts | Half 0 | Half 1 |
|---|---|---|---|
| 16-bit | off | 104,025 to 107,540 | 104,373 to 107,888 |
| 16-bit | 3 | 104,259 to 107,774 | 110,383 to 113,898 |
| 8-bit | off | 100,919 to 104,434 | 101,654 to 105,169 |
| 8-bit | 3 | 101,153 to 104,668 | 107,519 to 111,034 |

With 8-bit weights and drafts the plan itself is 95,328,580,164 bytes on half 0 and 102,003,857,196 on half 1; 10,240 MiB must stay free beside it. Setup has half 0 judged before a question only when drafts are on: 8-bit weights alone need less than the pair needed before.

## Three Macs (`advisor_mac_chain`)

`[features] advisor_mac_chain = true` lets three paired machines hold one model, one stage each. It is off by default. While it is off, `setup` does not know `--machines`, no hook is registered for a recorded chain, and `status` asks no other machine; `remove` always works.

- `ragon-admin advisor setup --machines A B C`: the same line on each machine, the last one first. The machine finds its stage by its node id or host name. A machine that is not named stays an ordinary node, and nothing changes there.
- `dreamference/advisor/stage_layout.py` holds what differs between the pair and the chain: program, model, layers of each stage, repository and environment. Everything else is one rule for any number of stages.
- `state.json` lists the machines (`machines`; empty for a pair). `link.peers` holds the key of the stage before this one, for stage 0 of the next one. The middle stage also has `link.next`, the key of the stage behind it.
- A stage is healthy when its process runs, its files are whole and its record names the same program, model and split as the others. Stage 0 asks the two others for their records over the pairing's ssh. `status` names each stage and exits 1 while one is lost.
- With `advisor_time_limit` on, the 90 seconds are the time to answer. A DGX Spark pair loads half of the model for each question: the session shows “The advisor is loading its model (at most 180 s).”, that load may take up to 180 seconds, and the 90 seconds start once it has loaded.
- A consult that fails shows “The advisor did not answer, so this session goes on without advice.” whatever `advisor_time_limit` says. A question the user skipped shows nothing.
- Stage 1 listens only once stage 2 is there. It waits for it for 300 s after its own load (`--up-wait`). Setup allows 900 s for the load. From the program's line that the load is over (`stage 1: ... loaded in ...`) it allows those 300 s and 60 s more, so it can report when stage 2 does not come up. At either limit it says what the stage was doing, asks stage 2 itself and says whether it answered, and stops the stage. Setup describes recognized refusals in fixed wording and gives the log path for details. The stage's own text stays in that log.
- Setup on the machine of stage 0 exits 1 and names the stages while one of them does not answer. Its own stage stays set up.
- The program is `ragon-mac-stage`, and releases do not include it yet. Node and engine agreed on its options, exit codes and output in `tests/data/mac_stage_options.json`. The stand-in stages refuse what is not in it, and `tests/test_mac_stage_options.py` runs the node's own commands through the real program when it is on the PATH or named in `RAGON_MAC_STAGE_PROGRAM`. Setup checks the three-stage manifest against its release pin before fetching any model file. The pin covers the checkpoint files and their stage assignments. A native Mac node does not answer the requests between the machines yet, so setup refuses there, as for a native Windows node.

`python3 scripts/advisor_answer_gate.py --prompts P --reference R --out NEW` runs on the machine of stage 0. It asks the 120 recorded questions and compares the tokens, gaps and digests of every answer. Exit 0: all are the same; 1: one differs; 2: not everything could be asked. With `--minutes M` it starts no question after M minutes, and the same command goes on where it stopped; the stage program refuses a file with answers of another program, config, index or stop set. `tests/test_advisor_answer_gate.py` runs it against three stand-in stages. Speed and memory are measured later, on the real machines.

Two more scripts prepare it. `scripts/advisor_gate_prompts.py` renders the questions with the checkpoint's own `chat_template.jinja` and `tokenizer.json` and writes the hash of the token ids into each line; the stage program stops with exit code 5 when its own rendering differs. `scripts/advisor_stage_answers.py` records the reference: all three stages as processes on one Mac that has the memory for the whole model, joined over its loopback address. It proves that three machines answer as one does, not that the model's answers are good. It also asks three Macs whose stages were started by hand (`--peer`), and `advisor_answer_gate.py --compare-only` judges those answers. `--compare-only` needs both files of answers with their records (below). The program takes its stop tokens from stage 0's folder, and only the checkpoint's `generation_config.json` names the end of a turn (248046). So the recorder and the gate ask nothing when that file is missing or does not name it, and they refuse answers whose run did not stop there. Copy the published file into every stage folder.

**What a file of answers belongs to.** The stage program identifies a model by its config and index only, and both stay the same when a weight file gets other bytes. So `scripts/advisor_answer_record.py` keeps `ANSWERS.record.json` beside the answers: the SHA-256 of each question's line, of every `*.safetensors` file of each stage, and of the answers so far. Every block hashes the weight files again before a question is asked, and refuses to go on when a question, a limit, a weight file or an answer changed. Answers without a record are never continued or compared. A stop can leave one last answer that the record does not count yet: the gate stays open on such a file, and the next block cuts that answer off and asks it again.

- Stages 1 and 2 on other machines are hashed there, in each block and before their stage starts: `python3 advisor_answer_record.py FOLDER > ANSWERS.stage1.json` (and `stage2`), then the list goes beside the answers on the machine of stage 0. A block deletes the lists it took, so the next one needs new ones.
- Both files of answers must name the same weight files with the same SHA-256 for each stage. Make the reference from copies of the three stage folders, not from the whole checkpoint, when the three machines hold stage folders.
- The gate also refuses a file that mixes two runs or answers a question twice, two files of another model, chunk or stop set, and the reference as its own `--out`: the file itself, a link to it, or an answer copied with its times. Another build of the program is allowed between the two files, and the gate names both.
- Not seen: a weight file that changes after it was hashed, in the same block, and whether a stage on another machine was started from the folder that its list names.
- Hashing reads whole files with their holes: about 98, 71 and 71 GB for the three stage folders of the 48-layer model. One reader hashes 1.7 GB/s on an Arm server (Neoverse-V2) and eight files are read side by side, so the disk is the limit; no Mac was measured. `--minutes` counts it.

## What an advisor machine does not run

An advisor machine needs no desktop session and runs nothing beside its half of the model: no normal model server on any port, no search, image search, speech-to-text, mail, embedding or text-to-speech service, and never the [code forge](forge.md). Updates, the watchdog and status go on. Setup stops them before the model loads and says so in one line. When a model server does not stop, or Docker does not say whether one runs (also because its client is missing, except on a Mac, where no model server is a container), setup loads nothing, names the command that stops it and puts everything back; a server that still runs keeps its memory-pressure guard. `ragon-admin server start` stops what runs all the same, then refuses and names `ragon-admin advisor remove`; a model set from the primary and the restart on the emergency page are refused too, and the primary offers the machine no first model. The model gate and the accounts service stay, because a primary signs its clients in there. `ragon-admin status` and `ragon-admin advisor status` show what is off. Containers are stopped, not removed, and the forge's data stays on the disk.

`ragon-admin advisor remove` starts exactly what ran before and sets the desktop back for the next boot, and so does the end of the pairing. A setup that fails or is cut off, by Ctrl-C, a dropped session or a terminate signal, starts it again too; after one that was killed, `ragon-admin advisor remove` does, and `ragon-admin advisor status` says so. When the advisor's engine does not stop, its memory is not free: then the setup stays on record, nothing is started, and `ragon-admin advisor remove` is the way back. The model server comes back through `ragon-admin server start --port <port>` in the background, with the configured model and options; its output goes to `~/.local/share/dreamference/logs/emergency-restart.log`. A service that does not start is tried again at the next `ragon-admin server start`. A model server stays on record until a `ragon-admin server start --port <port>` saw it answer, or `ragon-admin server remove --port <port>` removed it; a start for another port leaves it there. This follows from the setup; there is no switch for it. A single machine that serves a whole advisor model is no half of a pair and keeps its services. On Windows, setup checks the peer before it changes the native model server. After registering its stage it records whether the server was running, stops it, and confirms the stop before starting the stage. A failed or interrupted start of a new stage takes its service out before restarting the displaced server. If service removal fails, the record stays for `ragon-admin advisor remove`. On a Mac the stage also waits for the native supervisor to stop. Removal and the end of pairing restart a previously running supervisor once the half is gone. A native server start, including a service start after an update, refuses while the machine holds a half. The tests are in `tests/test_advisor_command.py`: `test_a_server_start_beside_a_windows_half_leaves_the_box_folder_as_it_is`, `test_a_server_start_refuses_while_a_windows_setup_still_holds_the_box`, `test_a_windows_setup_cut_off_after_registration_restores_the_model_server`, `test_a_windows_removal_starts_the_model_server_only_once_the_service_is_gone`.

On a Mac, Advisor status lists the model server under “off here” even after a reboot leaves its launchd job waiting. When removal confirms that the supervisor is running again, it clears the recovery record. If the model is still loading, removal says the server is starting. If the supervisor cannot start, removal keeps the record and names the retry command.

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

The launcher registers the `PostToolUse`, `Stop` and `SessionStart` hooks when a session starts, from the recorded setup or the primary's answer. A session start never searches the network. With neither, with a setup that does not verify, on half 1's box outside a cluster (it has no address to ask) or with `advisor.level` off, it registers none and removes those of an earlier session.

The `SessionStart` hook asks nobody. When a session begins (not when it is resumed, forked or compacted), before its first tool, it saves the commit and a hash of `git diff` against it, so the review at the end of a turn counts only what changed later. Both git calls together get 2 seconds. The hash is left out when git needs longer and when a submodule is changed, whose diff does not show further edits in it. A session without the hash (also a resumed one, or one from before an update) tells its edits from older ones by the files' times, to the second: an edit made in the second of the start, and a file deleted before it from a folder that is written later, then count as the session's.

A hook looks at the network only when its event asks for a consult, and not at all for the Advisor of this box (its address is on 127.0.0.1, so half 0). When the setup records another box, the paired node that resolves then must have the recorded address and certificate; otherwise nothing is sent.

`ragon advise --status` looks for the advisor node, first match wins: the paired node named by `advisor.node` in the Dreamference config (`RAGON_ADVISOR_NODE` wins over it), the node used last time, then a paired node that advertises `advisor=1`. An unpaired node found on the network is only suggested for pairing. A name several paired nodes share means the one of them that advertises the advisor; when that is not exactly one, no node is asked and `ragon advise --status` says why. When two of these searches overlap, the older one never replaces what the newer one found. An Advisor set up on this box comes before all of these.

A session belongs to the pairing it started under. After this box is set up with another peer, sessions that are already open stop asking; new ones use the new pairing.

- `advisor.level` in the Dreamference config, or `RAGON_ADVISOR_LEVEL` for one session, is `auto` (default: consult when the same command still fails after two fix attempts, and before the session stops), `verdict` (before it stops only) or `off`. Case does not matter, a blank value counts as not set, and any other value means `auto`. A repository's own `dreamference.toml` can lower the user's level, never raise it; a key it does not set comes from the user's file.
- `ragon advise --status` shows the node found, the level and whether a session on this box asks it (at `/airgapped on` it searches no network and shows the remembered node); `ragon advise "<question>"` asks once about the current directory.
- The `ragon advise --hook PostToolUse` and `Stop` session hooks exit 0 when a consult fails. A question too long to send is not sent, and the session shows “advisor packet exceeds the size limit” with any setting. By default they otherwise continue silently and wait up to 3 minutes for an interactive completion or 20 minutes for a background completion. Set `advisor_time_limit = true` under `[features]` in the Dreamference config to give either kind of consult 90 seconds in total, including the probe and any retry. If the pair is unavailable, refuses, or misses the deadline, the session shows “The advisor did not answer. Continuing without advice.”
- Set `advisor_short_context = true` under `[features]` in the Dreamference config to send only the current task, the last steps and the question, in at most 4096 bytes. The question is never cut: one that does not fit is not sent, and the session says so. It is off by default, and the full packet is then unchanged.
- Set `advisor_effort_rule = true` under `[features]` in the Dreamference config to ask short lookup questions, such as “Where is the retry limit defined?”, at low reasoning effort. Every other question, and every question while the switch is off (the default), is asked at high effort.
- Set `advisor_stream = true` under `[features]` in the Dreamference config to see the advice as the pair hands it over, in the terminal and in the desktop and web windows of the session. Skipping the question stops the work of both boxes, and an answer that breaks off shows “the advisor did not answer”. An answer in the wrong form is asked for once more, within the same time limit, and starts on a new line. A terminal that has no room for the text for a moment gets the rest when it has; one that takes no more text by the time limit ends `ragon advise` with an error. After a skip or the time limit `ragon advise` starts no further text of the answer and ends at once with status 1; the one text that the system was already writing may still appear, whole or cut off. This holds for the last text too, and a skip still counts until the command's own last check for one, which comes after the last text is written, as the command writes the end of the answer: a skip pressed before that check ends `ragon advise` with status 1, as skipped, so having the last text on the screen does not yet mean that the answer counted. Only the end of the command with status 0 does. It is off by default, and the answer then appears when it is whole.

## Two Windows nodes (preview, for development)

Ragon 0.9.12 has no Advisor on Windows; it comes in 0.9.13. `[features] advisor_windows_pair` stays off, and the user page names no switch. Without it every `ragon-admin advisor` command on a Windows box says that the Advisor for Windows comes in 0.9.13 and changes nothing. Only `stop`, `status` and `remove` still work on what an earlier setup left: a registered stage, an offer or a stage folder in the `RagonAdvisor` folder, or this profile's record, keys or model of a setup. `stop` ends a registered stage and an open offer and leaves the rest. The `RagonAdvisor` folder by itself is no setup, because it outlives a removal. The rest of this section is with the switch on.

The native Windows node includes `ragon-admin` and the runtime it needs. Setup also needs the node’s engine program, `ragon-advisor-packed.exe`. After installing the node, open a new PowerShell window as administrator on each computer.

Both computers need the native Ragon node, each paired with the other. The preview is off until you switch it on in `~/.config/dreamference/config.toml` on both:

```toml
[features]
advisor_windows_pair = true
```

### Disk space and time

Setup makes each computer's half of the model on that computer. It downloads the published model from Hugging Face one file at a time, checks each file, converts it and deletes it before the next. Each computer needs:

- **About 100 GB of free disk space.** Setup checks this first and stops when there is less. About 89 GB stay in use afterwards.
- **A download of 204 GB.** Both computers download all of it, because every file holds parts of both halves. That takes about 30 minutes at 1 Gbit/s and about 5 hours at 100 Mbit/s. The conversion comes on top: about 10 seconds for each of the 33 files on a fast Linux computer, so about 6 minutes in all. Only two files were timed, and none on Windows yet.

When setup is interrupted, start it again. It keeps the converted files that are complete and goes on with the next one. If a converted file is not exactly the expected one, setup stops and does not use it.

### Running the pair

Use the paired node names in place of `FIRST` and `SECOND`. Run these commands in order:

1. On the first computer, run `ragon-admin advisor setup --half 0 --peer SECOND`. It offers its half and exits when the other computer has no offer yet.
2. On the second computer, run `ragon-admin advisor setup --half 1 --peer FIRST`.
3. Repeat the first command on the first computer to finish the pair.

Each computer then runs its half, the program `ragon-advisor-packed.exe` of the node, as the Windows service `RagonAdvisor`, under an account of its own. The service starts only when you start it, also after a restart of the computer.

On the computer with the second half (`--half 1`), setup opens TCP port 7611 in the Windows firewall, so that the other computer can reach it. The rule `Ragon-Advisor-Link` allows incoming connections to `ragon-advisor-packed.exe` only, on private and domain networks, from any address there. The two halves recognize each other by their pairing keys. Setup says this before it opens the port, and `ragon-admin advisor remove` closes it again. The first half opens nothing.

`ragon-admin advisor status` has a line for each half, for example:

```text
Windows service: running.
Stage 0 on this box: loaded, but without the other half (the link was lost).
Stage 1 on SECOND: not connected.
Sessions can continue without advice.
```

When the other computer is off, restarts or loses the network, the session goes on. It shows “The advisor did not answer. Continuing without advice.” each time it wanted to ask. The first half connects again by itself.

With the switch off, nothing is installed, started or opened to the network, and the node refuses the other computer's requests. Switching the preview off does not stop a half that runs. To end a pair, run `ragon-admin advisor remove` on both computers. It deletes the service, its key, its firewall rule and what the node answered with. Uninstalling the node deletes the same on that computer, but not the pairing on the other one.

An update of the node stops the advisor. Both halves have to run the same engine program, so update both computers and set both up again.

## The packed halves of a Windows pair

The Windows engine opens packed weights (`ragon-advisor-nvfp4-i8-v2`), not the published checkpoint. The packed halves are published nowhere: setup makes this box's half with `WindowsPairSource`, which packs a file when the model store asks for it.

- Disk: 88.7 GB for half 0 or 88.2 GB for half 1, and beside it one checkpoint file of at most 8.9 GB. Setup counts both before it starts. The download is the whole checkpoint, 204.5 GB in 33 weight files, on each box.
- Checks: each checkpoint file against its pinned hash, and each packed file against `dreamference/advisor/data/windows_pair_manifest.json`. A box whose arithmetic differs is refused at its first file. Packing gave the same bytes on arm64 Linux and, for the two checkpoint files tried, on x86-64 Linux; it has not run on Windows yet.
- PyTorch does the packing. Setup loads it before the first download and refuses when it does not load.
- Time: about 10 seconds for a checkpoint file on a 32-core x86-64 box, with at most 5 GB of memory. The download takes far longer.
- An interrupted setup goes on after the last finished packed file. The checkpoint file in work stays in `model/checkpoint` for it, counts toward the room that setup asks for, and is deleted at the end.
- The engine gets the SHA-256 of the packed `manifest.json`. That is not the model store's digest, which also covers `tokenizer.json`.

To pin another pack, run `python -m dreamference.cli.advisor_windows_weights pack CHECKPOINT NEW_DIR`, replace the manifest file with the new `manifest.json`, and set the numbers in `windows_pair_pins.py`.

## Limits

- Text only. Images are a later release.
- One conversation at a time first. Context: the memory of a stage is planned for 65,536 tokens of context (the paragraph on
  memory under 8-bit weights); setup gives the stage program no other limit. A session's packet is cut to 192,000 characters,
  about 48,000 tokens at four characters each, with at most 40,000 characters of diff in it, and the answer to 700 tokens
  (`DEFAULT_CAP_CHARS`, `DIFF_CAP_CHARS` and `SYSTEM_PROMPT` in `ragon-rs/advise/src/packet.rs`).
- Interactive wait: Ragon waits for a limited time, then continues alone. While a session in the terminal waits, its status line begins with “Alt+S to skip”, and Alt+S ends the wait at once: Ragon goes on without the advice. The skip is for that session, or for the agent on the screen, and no other: the key writes `skip-<thread>` in the advisor's folder. A terminal that stayed open while Ragon was updated still writes the old shared file, so its key does nothing until it is started again. When other hooks run at the same time the line reads “Running hooks”, and Alt+S works there too. With `advisor_stream` on, the advice takes the place of the line as it arrives, and Alt+S still ends the wait. On a Mac the terminal must send Option as Alt, as for Alt+, and Alt+. (the reasoning effort). A session on another machine (`--remote`) does not show the key, because the wait is there. The desktop and web windows have no skip key.
  The wait limit is 3 minutes for an interactive completion and 20 minutes for a background completion, which is what a
  Night Shift task and an automation get. With `[features] advisor_time_limit` on it is 90 seconds for either (`Env::new`,
  `from_vars` and `TIME_LIMIT` in `ragon-rs/advise/src/hook.rs`).
- Night Shift: a task asks as a background completion, so each consult waits up to 20 minutes, inside the task's own time limit
  (90 minutes unless `[night] task_timeout` says otherwise). A command gets no more than the two rounds of the next point.
  Night Shift sets no cap of its own.
- Advice that is followed and still fails gets one more round; then Ragon stops and tells the user. After a pass the count starts again. A run that was started before the last answer about its command never counts for a later round, whatever happened in between: a pass, an answer about another command, a resumed session or an update of Ragon.
- When the pair is busy, the next asker asks again for up to 60 seconds and then goes on without the advice. There is no list of waiting questions, no position is shown, and interactive asks do not go before background ones: whoever asks first after the pair is free is answered. With `[features] advisor_time_limit` on, a busy pair is not waited for.
- If the link drops, the answer fails cleanly, Ragon is never blocked, and the pair reconnects by itself.
- Speed, measured on our own two DGX Spark. With 8-bit weights and drafts, the default, the pair writes 22.5 tokens a second
  (the median on five code prompts). With 16-bit weights and drafts it wrote 17.57 on the same prompts, on an earlier build.
  In a separate run, with 16-bit weights and no drafts, it wrote 9.45. Prompts are read more slowly with 8-bit weights: see
  the table under [8-bit weights](#8-bit-weights-advisor_8bit_weights). None of these is compared with a public result, as
  we have not run the same test ourselves (D-claims).
- Sessions use the advisor by default after setup. To remove it, run `ragon-admin advisor remove`.
- The DGX Spark pair is a product feature and carries no Preview label. Three Macs and Windows keep theirs. `[features] advisor_out_of_preview = false` brings the label back: `ragon-admin advisor` reads it from the Dreamference config, and the product site reads it at build time from `DREAMFERENCE_CONFIG_PATH` or the checkout’s `dreamference.toml`.

## 0.9.11 security review

AD1 remains open after #1318. The advisor accepts cleartext HTTP only on a
literal loopback address and uses a pinned CA for HTTPS. The release gate still
requires both manual and hook consultations to honor the parent session’s
air-gap policy. Re-review also needs evidence that the launcher selects the
paired endpoint and its pin together and that the staged engine runs in its
intended sandbox.
