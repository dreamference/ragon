# Ragon Advisor Node: a dedicated DGX Spark that runs a larger model from SSD and advises the main model

**Status:** *0.9.11–0.9.12 baseline shipped (`dreamference/advisor/`, `ragon-rs/advise/`); updated 2026-12-30 with the 0.9.13 feature sections (§13–§21) and the owner's benchmark law (§0.4).* Sections 1–12 preserve the 2026-12-07 single-box SSD proposal, measurement design and initial requirements (`ADV-N1`–`ADV-P1`). In 0.9.11–0.9.12, the shipped advisor took the form of a **sequential two-machine DGX Spark pair** (`ragon-glm53-pair`, `nvidia/GLM-5.3-Flash-NVFP4` split `0–23` / `24–44` across two 128 GB boxes, `dreamference/advisor/stage_layout.py:64-73`), consulted by `ragon advise` session hooks (`ragon-rs/advise/`) on loopback (`127.0.0.1:8730`) or through the cluster primary's front door (`/ragon/v1/advisor/v1/...`, [FRONTDOOR](./DREAMFERENCE_FRONTDOOR.md) R34). Sections 13–20 specify the open 0.9.13 features (#248 with #75, #5371, #92, #5372, #94, #209, #5124, and #5117 beyond `specs/DREAMFERENCE_RAGON_SERVICE.md` §13.8); §21 lists the open owner questions with the defaults written into §13–§20.

**Builds on:**
- the client and node split, the advertised TXT records, `node.json`, pairing and `ragon-admin node set` ([RAGON_NODE](./DREAMFERENCE_RAGON_NODE.md));
- the primary front door, advisor node-group routing and single-model-plus-advisor site rule ([FRONTDOOR](./DREAMFERENCE_FRONTDOOR.md) §2.4.7 R32, R34, §2.5 R35) and the supervised stage service, FlatBuffers engine link and DGX Spark RDMA transport (`specs/DREAMFERENCE_RAGON_SERVICE.md` §13.1–§13.8);
- the launcher's trusted-hook registration, which the compaction ledger already uses ([RAGON_CODEX](./DREAMFERENCE_RAGON_CODEX.md), [RAGON_COMPACTION](./DREAMFERENCE_RAGON_COMPACTION.md));
- the model matrix, the engine recipes and the host-safety layer ([MODELS](./DREAMFERENCE_MODELS.md), [INFERENCE](./DREAMFERENCE_INFERENCE.md));
- the SWE-bench runner and its nights ([RAGON_SWE_BENCH](./DREAMFERENCE_RAGON_SWE_BENCH.md)), Night Shift ([RAGON_NIGHT_SHIFT](./DREAMFERENCE_RAGON_NIGHT_SHIFT.md));
- fleet provisioning for a further DGX Spark ([RAGON_FLEET](./DREAMFERENCE_RAGON_FLEET.md)) and the platform bands ([PLATFORM_QUALITY](./DREAMFERENCE_PLATFORM_QUALITY.md)).

Estimates are marked **[E]**: nothing in this document was measured on an advisor box, and the earlier draft's figures were read from model cards and forums, not run on SM121.

---

## 0. The owner's decisions

### 0.1 Decisions of 2026-12-07

| # | Decision | What it means here |
|---|---|---|
| A1 | **New scope for 0.9.11:** support for an advisor DGX Spark node that runs a larger model read from SSD and advises the main model. | The whole document; the on-hold status of the earlier draft ends. |
| A2 | **Role: both.** The advisor gives advice on hard steps during the task and a verdict on finished work. | Two consult kinds, `stuck` and `verdict` (§3). |
| A3 | **Box: a dedicated second DGX Spark**, not the same machine in its idle time. | The 2026-11-30 idea of a judge on the same box in idle time is replaced (§1.2). The advisor node answers consults only, from interactive sessions, Night Shift and automations; it runs no coding session and no other model (§5.4). |
| A4 | **Default: on when an advisor node exists.** | No setting is needed; a session that finds an advisor node consults it (§3.6). |
| A5 | **Model: measure two or three candidate large open models and ship the best.** | The measurement plan (§6); the owner names the candidates (A8), and the shipped model is the one of them that wins §6.4, not a pre-chosen one. |
| A6 | **Calls: when the main model is stuck, and before it finishes.** | The two triggers (§3.2, §3.3). |
| A7 | **Model size: the best quality that fits the SSD; minutes per answer are accepted.** | Size is bound by disk, not by memory (§4.1); time is bound by a stated limit (§3.5). |
| A8 | **The owner names the candidate models:** the coordinator brings a short list of what fits the SSD, with scores and licences, and the owner picks (owner answer Q101 of 2026-12-07). | §6.1's rule produces the short list for the owner, not the choice. |
| A9 | **First, measure how much slower SSD is:** the first row measures three candidate models read from SSD on a DGX Spark (seconds per token, batch throughput) before the model is chosen; the owner asked and no measurement exists. | Row AD0 (§10), ahead of every other row; the model choice depends on it and on the owner's pick. |
| A10 | **Time limits: 10 minutes when stuck, 20 minutes for the verdict** (owner answer Q102 of 2026-12-07). | §3.5. |
| A11 | **The main model waits during a `stuck` consult** (owner answer Q103 of 2026-12-07). | §3.5. |
| A12 | **A `revise` verdict may stop a finish once per turn** (coordinator default, owner may veto, question Q104). | §3.3, ADV-T3. |
| A13 | **Night Shift uses both kinds,** `stuck` help and the verdict (owner answer Q105 of 2026-12-07). | §1.1, §3.7; the cost is up to 10 minutes per `stuck` consult against the 90-minute task limit. |
| A14 | **The advisor node also serves Night Shift and automations.** | §1.1, §3.7, §4.4. |
| A15 | **The advisor box is not a normal coding node; a warning if forced** (owner answer Q106 of 2026-12-07). | §5.4, ADV-N4. |
| A16 | **The advisor caches the most-used weights in memory to run faster:** the hot layers and experts stay resident, the rest is read from SSD on demand. | §4.2; AD0 reports the speed with and without the cache and the hit rate; row AD11 builds it. |

### 0.1b Decisions of 2026-12-08

| # | Decision | What it means here |
|---|---|---|
| A17 | **The three models measured first: DeepSeek-V4-Pro-0813, GLM-5.2 and Kimi K3.** The coordinator brought five candidates (the best open models that fit the SSD, with scores, size and licence) and the owner picked three; MiniMax M3 was offered and not chosen (owner, 2026-12-08). | §6.1; row AD0 measures these three. |
| A18 | **One model at a time on the advisor box: download, measure, delete, next.** A copy of each stays on the project's model store, so a model is never downloaded twice. | Row AD0; the box's SSD holds one candidate at a time. |
| A19 | **The measurement reports each model's benchmark gain in three roles:** as judge of attempts (the pick among a night's attempts), as verdict before finishing, and as hint when stuck; in points on SWE-bench Verified with their intervals, and in minutes per task (owner, 2026-12-08). | §6.3, ADV-Q4. |
| A20 | **The advisor box is a fleet DGX Spark for now; a further DGX Spark is not bought yet** and is decided after the measurements (owner answer C-19 of 2026-12-08). | §8; the box is given over from the fleet and stops being a test box for the main model while it serves the advisor. |

### 0.2 Earlier rulings that still bind

- 2026-11-06: nodes have no stored roles; what a node serves follows from the model assigned to it (RAGON_NODE). The advisor is a property of the assigned model, advertised like the main model is (§2).
- 2026-11-06 (1.0 gate rule, reused here as the bar): "not worse at p = 0.05 with a 3-instance margin", the rule written before each run (§6.4).
- 2026-11-30: a big-model judge was to read its layers from SSD, give one-word or checklist verdicts, and have a check loop; the owner asked for a draft only. The Codex-as-judge trial of the same day (the method and a ceiling, not an own-hardware judge) on 58 tasks from two nights: first attempt 53.4 percent, chooser v1 67.2, Codex judge 70.7, ceiling 74.1, so +3.4 percentage points over the chooser with a confidence interval of 0.0 to +8.6; accept or reject precision 84.4 and recall 67.5; median 29,000 tokens per pick. Reading: a judge helps by a few points on three attempts, and the gain is near the noise floor. This document therefore treats the gain as small and unproven until §6 shows it.

### 0.3 Open points, as answered on 2026-12-07

P1 to P6 were questions Q101 to Q106 of the 0.9.11 owner questions. The owner's answers of 2026-12-07 settle five; one stands as a coordinator default until the owner vetoes it.

| Point | Question | Status |
|---|---|---|
| P1 (Q101) | Which two or three models are measured | ANSWERED: the owner names them from the coordinator's short list (owner answer Q101 of 2026-12-07; §6.1); named on 2026-12-08: DeepSeek-V4-Pro-0813, GLM-5.2 and Kimi K3 (A17) |
| P2 (Q102) | The time limits of one consult | ANSWERED: 10 minutes for `stuck`, 20 minutes for `verdict` (owner answer Q102 of 2026-12-07; §3.5) |
| P3 (Q103) | Whether the main model waits during a `stuck` consult | ANSWERED: it waits (owner answer Q103 of 2026-12-07; §3.5) |
| P4 (Q104) | Whether a `revise` verdict may block the main model more than once | coordinator default, owner may veto, question Q104: once per turn (§3.3) |
| P5 (Q105) | Whether Night Shift tasks use the advisor | ANSWERED: both kinds, `stuck` and `verdict`; automations too (owner answer Q105 of 2026-12-07; §3.7) |
| P6 (Q106) | Whether the advisor box is also offered as a normal node when it has no advisor model | ANSWERED: no; a warning if a coding session is forced onto it (owner answer Q106 of 2026-12-07; §5.4) |

### 0.4 Rulings of late December 2026 and the benchmark law

| Date | Ruling | Where it binds |
|---|---|---|
| 2026-12-27 / 2026-12-28 | **Owner's law — benchmarks decide:** the advisor is judged by its effect on the **benchmarks** (SWE-bench Verified and the Ask set, advisor on, same build and box class, before against after), never by whether answers are identical token for token. A speed-up, parallel reduction or compact weight representation that leaves the benchmarks unaffected within normal run-to-run spread passes; one that lowers them does not ship, however close its intermediate tensors look. Token-equality checks (such as the 120-answer split gate when weights and arithmetic are unchanged) verify stage plumbing and act as quick pre-screens only; they gate nothing by themselves on answer-changing optimizations. Applied to 0.9.13 advisor speed and mode work (#248/#75, #5117) by the 2026-12-28 ruling, and standing law for all advisor changes from 0.9.14 on. | §13, §15, §18, §20 |
| 2026-12-21 / 2026-12-29 / 2026-12-30 | **Three Macs (3 × 64 GB) and two Windows AMD PCs (2 × 128 GB) ship as experimental in 0.9.13:** off by default, turned on and off by one explicit command whose output says `"experimental"`, no speed claim on the site, release never waits if the three-part floor is missed. Three-Mac stages run under the unprivileged service account without any root relay (`specs/DREAMFERENCE_RAGON_SERVICE.md` §13.1–§13.6, #5437). | §14, §15, §16, §17 |
| 2026-12-22 | **Compact Windows weight pack stays opt-in until proven:** storing converted Windows weights in a compact mixed pack becomes the default only after the exact pinned pack digest passes both the 120-answer split gate and the paired quality night against the 600-question 16-bit Spark reference (#209). | §17, §18 |
| 2026-12-28 | **Advisor host memory reclaim order:** try resizing/reclaiming the headless display carveout on DGX Spark first before kernel page-size or outside-the-kernel (`mem=`) changes; never install third-party OS images; any lower host-safety reserve needs explicit owner approval and one-command undo (#5124). | §19 |
| 2026-12-28 / 2026-12-29 / 2026-12-30 | **Two-box parallel Spark advisor over direct-cable RDMA:** build the RDMA engine link now (`specs/DREAMFERENCE_RAGON_SERVICE.md` §13.8, #5453) and add automatic two-box parallel mode on cabled DGX Sparks (#5117), keeping sequential mode for uncabled/slow links, forced-sequential config and other platforms. Follower nodes accept only their primary, with one exception: the data link between advisor stages paired and keyed by the primary. | §20 |

---

## 1. Goals, scope, what exists

### 1.1 Goals and non-goals

**Goals**
- A user with a main node and an advisor node types `ragon` and gets the agent as today, plus advice at two moments, with nothing to configure beyond assigning the advisor model to the second DGX Spark.
- If the advisor is absent, slow or down, nothing changes beyond a log line, and the task never waits longer than the stated limit (§3.5).
- Night Shift tasks and automations get both kinds, `stuck` and `verdict` (owner answer Q105 of 2026-12-07), as do the benchmark's arms; all three record them in their reports.
- A measured answer, on this hardware, to whether the advice helps and by how much (§6), before the default is claimed in a release note.

**Non-goals**
- A second coder, best-of-N sampling, or the advisor writing patches or running commands. It reads and answers in text.
- The advisor in the cloud. Model traffic stays on the local network, and the advisor box falls under the same air-gap rules as any node.
- Splitting one model across two DGX Sparks (a linked pair); this document's 0.9.11 single-box draft needed one box *(superseded in 0.9.12–0.9.13 by the shipped two-Spark sequential pair and §20's direct-cable RDMA parallel pair)*.
- An advisor on any platform but DGX Spark in 0.9.11 (§7; *extended in 0.9.13 by the experimental three-Mac chain in §14–§15 and experimental two-Windows-PC pair in §16–§18*).

### 1.2 What the earlier draft decided, and what stands

| Earlier ruling | Status |
|---|---|
| The advisor reviews, it does not code; its advice is a message the coder must check and may reject | **Kept** (§3.4) |
| No Codex patch: Codex hooks plus one launcher subcommand (`ragon advise`) | **Kept** (§3.1) |
| Fail open: no node, loading node, timeout, unparseable answer all mean no block and a log line | **Kept** (§3.5) |
| The packet is the transcript rendered by rule, not a summary; fixed order for prefix reuse | **Kept** (§3.4) |
| The `Stop` gate rule and the stuck rule | **Kept**; the stuck rule moves from a later phase to the first (§3.2, §3.3) |
| The advisor is Qwen3.8-Flash-Next in NVFP4, resident in memory beside a memory-mapped table | **Replaced 2026-12-07** (A5, A7, A8): the model is the best of two or three measured candidates the owner names, larger than memory, read from SSD with the most-used weights cached in memory (A16). Flash-Next stays as a measured control, not the answer |
| One DGX Spark, with the same box serving the judge in idle time (2026-11-30) | **Replaced 2026-12-07** (A3): a dedicated box |
| Status "on hold until a suitable advisor model is found" | **Replaced 2026-12-07** (A1) |
| `auto` review makes an interactive turn wait; the default for the TUI left open | **Replaced 2026-12-07** (A4): on when a node exists |
| The first signal is an offline replay of recorded trajectories | **Kept** (§6.3) |

### 1.3 What exists in the code today, and what is new

*(Historical 2026-12-07 pre-0.9.11 baseline; for what exists in `dreamference/advisor/` and `ragon-rs/advise/` on `next/0.9.13`, see §13.1–§20.1 below.)* A search of `ragon-rs/` and `dreamference/` on 2026-12-07 for the word "advisor" found no advisor feature. The hits were unrelated: advisory file locks and the fleet monitor's "advisory" peer answers, which mean an unverified identity. Therefore:

| Exists today | New in this document |
|---|---|
| The node advertisement, TXT records, pairing, `node set`, model assignment (RAGON_NODE) | An `advisor=1` record and suppression of `main` for a node whose model has role `advisor` |
| The matrix entry, engine recipes, pre-flight and the PSI watchdog | A matrix field `role`, a field `mmap_weights_gb`, an exclusive-node profile (§5) |
| The launcher's hook registration and trust entries (the ledger hook) | The hooks `Stop` and `PostToolUse` for the advisor, and `ragon advise` |
| The compaction ledger (files changed, failed commands, last test result) | Its reuse as part of the packet (§3.4) |
| Night Shift's report, the automations' inbox entries and the benchmark's arms | An advisor section in each (§3.7, §6) |
| Fleet provisioning of a further DGX Spark | Nothing: the advisor box is provisioned as any fleet box (§8) |

---

## 2. How the advisor is reached

- **Role by model, advertised like other node roles.** The matrix entry gains `role` with values `main` (default), `advisor` and the roles that already exist for sidecar models. A node whose assigned model has role `advisor` advertises `advisor=1` and does not advertise `main=1`, so an unprompted client never picks it as its coder. Nobody sets or stores a role (decision of 2026-11-06). The rest of the advertisement (state, model, context) is unchanged; a client asks `/v1/models` for the model and the context length.
- **The node is a node in every other respect:** it is paired, listed, assigned a model and stopped with `ragon-admin node` as any other.
- **The client resolves the advisor separately from its coder,** first match wins: `advisor.node` in the user's config (a node name), then the node remembered in the previous session, then the nodes in the paired list that advertise `advisor=1`, then a browse. No match means no advisor; the session runs as today. More than one match: the first paired one, and `ragon-admin node list` shows which.
- **Who calls it.** The main session's launcher registers the hooks when `ragon-admin advisor setup` recorded an advisor on this box (a node that only advertises one gets none); each runs the installed binary as `ragon advise --hook <event>`. The command builds the packet, sends one request to the advisor's model server and returns the answer to Codex as the hook's output. The same command is available by hand (`ragon advise "<question>"`).
- **What the transport is.** The same authenticated node channel the client already uses for the coder's model server; the advisor box opens no new port. Air-gap `on` applies to the client as it does to any node traffic: the request goes to the paired local node only.

Requirements:
- **ADV-N1.** A node whose model has role `advisor` advertises `advisor=1` and not `main=1`; a test reads the advertisement.
- **ADV-N2.** With no advisor node resolvable, `ragon` starts and runs a task exactly as before, adds no hook output and no delay beyond the resolution (under 2 seconds on a cache miss).
- **ADV-N3.** The advisor box's address, name and key never enter the repository; they live in the user's config and `node.json`.

---

## 3. When it is called, what it gets, how long it may take

### 3.1 Mechanism

Hooks and one launcher subcommand; no Codex patch. The earlier draft checked on the pinned Codex version that a blocking `Stop` hook continues the turn with the hook's reason as a user message, that the second stop arrives with `stop_hook_active` set, and that the model refuses unrelated work in a hook reason but acts on a finding about the task. The wording of §3.4 follows from that check. Phase 0 repeats it on the release's Codex version.

### 3.2 Consult kind 1, `stuck` (A6)

A `PostToolUse` hook evaluates a rule over the tail of the session's rollout. It consults when any of these holds since the last consult:
- the same failing command ran 3 times;
- 6 commands in a row exited non-zero;
- 25 tool calls passed without a changed file after work began.

The answer returns as `additionalContext` for the model's next step. The numbers are the earlier draft's starting values and are tuned by §6.3's replay (starting value, set by the measurement of row AD6).

### 3.3 Consult kind 2, `verdict` (A6)

A `Stop` hook runs at the end of a turn and reviews it when all hold: `stop_hook_active` is false; files changed since the last consult; and either a test command ran in the turn or the last assistant message reads as completion. A turn that only answered a question, only read code or stopped to ask the user is not reviewed. The verdict is `accept`, `revise` with findings, or `unsure`. On `revise` the hook blocks once with the findings as the continuation prompt (coordinator default, owner may veto, question Q104: a second `revise` in the same turn does not block again, the findings are shown and the turn ends; the alternative is two rounds, which doubles the wait for a small expected gain).

### 3.4 What is sent, and how the answer is framed

- **Packet, in fixed order:** the advisor's system prompt; every user message verbatim; the session's items in order with long outputs clipped to their start and end; the ledger; the current diff against the session's starting commit with a stated cap; the question (a fixed request for `verdict`, "what is blocking progress" for `stuck`, the asker's text for a manual call).
- **Size.** A packet over the cap (48,000 tokens, a starting value set by the measurement of row AD0, which times prompt reading per candidate, **[E]**: recorded sessions peak at a median of 14,000 prompt tokens and a p90 of 31,000, RAGON_COMPACTION) is cut from the middle of the oldest tool outputs first, never the user messages or the diff. The cap is lower than the model's window on purpose: prefill on a model read from SSD touches every expert (§4.3), so each extra token costs time.
- **Answer:** a JSON object (verdict, findings with file and line, one next step), at most 700 tokens, validated against a schema; one retry on an invalid answer.
- **Framing for the coder:** the advice reaches the main model as a finding about its own task that it must check against the code and may reject. Advice that asks for unrelated work is dropped by the hook.
- **Prefix reuse:** the fixed order lets a second consult in the same session reuse the first one's prefix in the advisor's cache, which matters when every prefill streams the weights.

### 3.5 Time budget, slow and down

The owner accepts minutes per answer (A7). The task still never blocks beyond a limit:

| Case | Behaviour |
|---|---|
| Advisor node not found, not paired or not answering a 2-second probe | no consult, one log line, the task continues |
| Advisor model still loading (`state` not ready) | no consult, one log line; the task does not wait for the load |
| Another consult is running (the advisor serves one at a time, §4.4) | wait up to 60 seconds in the queue, then skip with a log line |
| `stuck` takes longer than its limit | stop waiting, drop the answer, one log line, the task continues |
| `verdict` takes longer than its limit | the same: no block, the turn ends as it would have |
| Engine error or invalid answer after one retry | no block, the raw answer kept in the log |

Limits: `stuck` 10 minutes, `verdict` 20 minutes (owner answer Q102 of 2026-12-07; Codex's own default hook timeout is 600 seconds, so the hook's `timeout_sec` is set explicitly). During a consult the status line shows the hook's message, for example "Advisor on the advisor node is reviewing (up to 20 min)". Whether Esc ends the wait without losing the turn is a check of row AD2, because the design needs it; if Codex cancels the whole turn, the owner is asked before either limit changes; until the owner answers, the limits stay at 10 and 20 minutes and Esc during a consult ends the turn, which the status line says.

The main model waits during a `stuck` consult (owner answer Q103 of 2026-12-07). The alternative was to let the main model keep working and inject the advice when it arrives; it hides the latency but the advice may arrive after the model has changed course, and Codex hooks have no such asynchronous channel without a patch. The wait is cheap: a stuck model is not producing anything.

Requirements:
- **ADV-T1.** No consult makes a task wait longer than its limit plus 30 seconds; a test with a stub advisor that never answers checks it for each kind.
- **ADV-T2.** Every skip and every timeout writes one line to the session's advisor log with the reason.
- **ADV-T3.** A `revise` verdict blocks at most once per turn (coordinator default, owner may veto, question Q104).
- **ADV-T4.** A Night Shift task and an automation run with a stub advisor make both consult kinds, `stuck` and `verdict`, and the task's report or inbox entry records each consult's kind, verdict or advice, and latency.

### 3.6 On by default (A4)

When a node resolves (§2), consults are on. `advisor.level` takes `off`, `verdict` (no `stuck` consults) and `auto` (both, the default); `ragon advise --status` prints what a session would do; at air-gap `on` it sends no browse and names the remembered node, because the desktop app runs it unasked. With no advisor node the level is moot. The advice is never forced on the model: findings are text it weighs.

### 3.7 Night Shift, automations and the benchmark

Night Shift tasks and automations use both consult kinds, `stuck` and `verdict` (owner answer Q105 of 2026-12-07; the advisor node also serves Night Shift and automations, A14). The cost, stated plainly: each `stuck` consult can stop the task for up to 10 minutes while the main model waits (A11), against Night Shift's 90-minute task limit, so a task with several consults loses a large part of its time to them; a `verdict` adds up to 20 minutes at the end. The limit is not raised for this. Each consult's kind, verdict or advice, findings and latency go into the task's report (Night Shift) or the inbox entry (an automation). The benchmark records the same fields per instance, and runs with the advisor off for the control arm of §6.

---

## 4. The SSD read path and the memory budget

### 4.1 What "fits the SSD" means

The model is larger than the box's memory and is read from its SSD. The size bound is the disk: weights on disk must leave at least 100 GB of the filesystem free (starting value, set by the measurement of row AD2, **[E]**: for the engine's caches, the packet logs and a second model's download during a swap). The earlier draft read 292 GB free on the first DGX Spark's one filesystem, so a single node's disk is the binding fact; the advisor box's disk size is a question for the owner (§8). "Best quality that fits" is then a ranking by §6's measured score among the candidates whose files fit.

### 4.2 Memory budget on 128 GB

The numbers below come from the earlier draft's reading of a DGX Spark; nothing was measured with a model read from SSD.

| Item | GiB | Basis |
|---|---|---|
| Memory the OS sees | 121.6 | `MemTotal` read on a DGX Spark |
| Kept outside the arena by the pre-flight (`HOST_MEMORY_RESERVE_GB`) | 11.2 | INFERENCE |
| earlyoom's SIGTERM line (5 percent available) | 6.1 | read from its flags |
| OS, Docker and the engine process | about 5.5 | assumed **[E]** |
| **Resident part of the model plus KV** | **at most 40 [E]** | attention weights, shared experts, embeddings and the KV pool for one 48,000-token packet |
| **Page cache for the streamed expert weights** | **the rest, about 55 to 60 [E]** | reclaimable; counted as available by earlyoom |

Notes:
- **The most-used weights are cached in memory** (owner, 2026-12-07: the advisor caches the most-used weights in memory to run faster). The hot layers and experts are pinned resident inside the "resident part" line above; the rest is read from SSD on demand through the page cache. Which weights count as hot and how much memory the pinned set takes are starting values, set by the measurement of row AD0 (speed with and without the cache, and its hit rate); row AD11 builds the cache into the launch recipe and keeps it inside this budget.
- The weights are memory-mapped read-only. Mapped file pages are reclaimable, so they do not count against the arena and do not push the host toward the OOM line; the pre-flight counts the mapped size against disk and page cache (field `mmap_weights_gb`), not against the arena.
- Nothing writes to the model files at run time. Reading is the only access; the node never copies the weights into memory beyond what the page cache holds.
- The pre-flight (`check_host_safety()`) and the PSI watchdog stay exactly as they are. The watchdog's trigger on memory pressure must be tested with the page cache churning, because streaming creates a steady reclaim that a normal load does not; Phase 0 checks that it does not fire falsely, and the thresholds are not loosened to make it pass.

### 4.3 What the SSD costs in time **[E]**

- **Decode** reads the experts the router picks. With the cache warm for the common ones, a token reads a fraction of the active weights from SSD; cold, all of them. For a mixture-of-experts model with about 16 GB of active weights at 4 bits and a sequential SSD read in the low single-digit GB per second, a cold token takes several seconds and a warm one under one second. A thinking answer of a few thousand tokens is then tens of minutes cold, which is why §3.5 sets limits and §6.2 measures the speed before any quality number.
- **Prefill** of a packet of tens of thousands of tokens touches every expert once per prefill chunk, so it reads the whole model from SSD at least once, in the order of a few minutes. This is the reason for the packet cap and the prefix reuse of §3.4.
- **Therefore** an answer takes minutes (A7). The one-at-a-time rule (§4.4) is a starting value, set by the measurement of row AD0: two requests may evict each other's cache, or a batch may share one pass over the streamed weights; AD0's throughput at several batch sizes decides.
- Whether a model on this engine can run with its expert weights memory-mapped from a file on SM121 is not known: the engine's offload path was never run there. Phase 0 settles it per candidate, and a candidate that cannot is dropped.

### 4.4 Concurrency

One consult at a time per advisor node (starting value, set by the measurement of row AD0). Requests queue for at most 60 seconds (§3.5); a session behind a long one skips. Night Shift's up-to-3 tasks, automations and interactive sessions share the node under this rule, with interactive sessions first: a queued interactive consult jumps ahead of a queued Night Shift or automation consult (starting value, set by the measurement of row AD7, which records how often a queued consult is skipped).

### 4.5 Exclusive node

An advisor node runs no other sidecar and no diffusion model (`exclusive`): every GB of page cache is the advisor's. The node's normal model server (on any port) and its other sidecars are stopped before the load: search, image search, speech-to-text, mail, the node API's embedding and speech services, and the code forge, which an advisor node never runs and which is not counted among the cluster's copies. Nothing loads while a model server still runs or while Docker does not say whether one does, and a model server that starts at the same moment and a setup keep each other out. Updates, the watchdog and status stay. It has no desktop session either: setup asks once. This holds for the two halves of a pair, not for a single machine that serves a whole advisor model. `ragon-admin advisor remove` starts again what ran and brings the desktop back (built, tracker #2862 and #2951).

Requirements:
- **ADV-M1.** The advisor's resident memory plus KV stays under the Phase 0 figure, and the host's PSI stays below the watchdog's trigger over a 10-consult run; the report names both.
- **ADV-M2.** The pre-flight refuses a model whose files do not fit the disk rule of §4.1 and says so.
- **ADV-M3.** A model file is opened read-only; a test asserts the open flags in the launch recipe.

---

## 5. The matrix entry and the node

### 5.1 Fields

| Field | Value | Why |
|---|---|---|
| `role` | `advisor` | §2 |
| `exclusive` | `true` | §4.5 |
| `mmap_weights_gb` | from the checkpoint, set per candidate | §4.2 |
| engine | the engine that Phase 0 shows can map the weights | per candidate |
| reasoning | thinking on, at the effort Phase 0 picks | the coder runs without thinking, so thinking is part of what the advisor adds |
| sampling | the per-engine safe sampler recorded in INFERENCE | the known sampler trap applies |
| context | at least the packet cap plus 8,000 tokens | §3.4 |

The launch flags live in the model registry, not in the launch builder (project rule). The advisor entry is added only for the winner of §6; the candidates are loaded in Phase 0 from a scratch recipe.

### 5.2 Assigning it

`ragon-admin node set <name> <advisor-model>` assigns the model; the node downloads the weights on the user's machine as it does for any model, and the download is checked against the disk rule. `ragon-admin node list` shows "advisor" for the node.

### 5.3 What the client needs

Nothing beyond the launcher. The consult is an HTTP request through the existing node channel and a hook, so a session on any client platform can use an advisor node (§7).

### 5.4 The box serves only the advisor

A node whose assigned model has role `advisor` is not offered as a coder (`main` suppressed). The advisor box is not a normal coding node (owner answer Q106 of 2026-12-07): it answers consults from interactive sessions, Night Shift and automations, and nothing else. A user who forces a coding session onto it with `ragon node use` gets a warning before the session starts (the box is the advisor node; a coding session fights the advisor's page cache and slows every consult); the session then runs, and the advisor's queue rule still applies.

Requirement:
- **ADV-N4.** `ragon node use` on a node that advertises `advisor=1` prints the warning of §5.4 before the session starts; a test reads it.

---

## 6. Measurement plan for the candidates (A5)

### 6.1 The candidates

**The owner names the candidates** (owner answer Q101 of 2026-12-07). The coordinator brings the owner a short list of open models larger than 128 GB of memory whose files fit the box's SSD, made by this rule: from the earlier draft's survey, keep models whose published coding scores beat the main model's and whose size is under the disk rule; list each with its size on disk, its published score on a code-agent benchmark, its licence (read before any download) and, once measured, row AD0's speeds. Order: the short list goes to the owner; the owner names three of them; row AD0 measures those three read from SSD; with those numbers the owner confirms the two or three candidates; §6.2 to §6.4 run on them only and the owner's pick decides among them only. The owner's pick of 2026-12-08 (A17) replaces this set for row AD0: DeepSeek-V4-Pro-0813, GLM-5.2 and Kimi K3. Before that pick, the survey listed these as the realistic set, all unverified on SM121: DeepSeek V4.1-Flash (763 billion parameters as published, about 246 GiB at 2 bits), GLM-5.3-Flash (about 180 GB at NVFP4 **[E]**), DeepSeek V4-Flash (167 GB as released). The survey also found no sparse-attention backend on SM121 for the older 671-billion model, so it is excluded unless that changed.

Controls, measured in the same runs and not candidates: no advisor (arm A), and the main model itself with thinking on as its own advisor (the cheapest possible advisor). The earlier draft's Flash-Next (124 GiB, fits in memory) is a third control if the box has a spare night, since it is the strongest model that needs no SSD.

### 6.2 What is measured, per candidate

The speed rows (SSD read rate, prefill, decode) are row AD0's numbers for a candidate AD0 measured, and are measured by row AD2 the same way for a picked candidate AD0 did not cover; the memory, load and answer rows are row AD2's.

| Measure | How | Why |
|---|---|---|
| Loads at all on SM121 with the weights read from SSD | the scratch recipe on the advisor box | a candidate that does not load is dropped |
| Resident memory, page cache, PSI during load and during 10 consults | the host's own counters | §4.2, ADV-M1 |
| SSD read rate during prefill and during decode | the block-layer counters | §4.3 |
| Prefill time at 8,000, 32,000 and 48,000 tokens, cold and warm | timed requests | the packet cap |
| Decode speed, cold and warm cache | timed requests | the limits of §3.5 |
| Answer time for a real packet, median and worst of 20 | timed | whether `verdict` fits its limit |
| Valid answer rate against the schema | parsed | fail-open rate |

### 6.3 The quality set

1. **Offline replay (cheap first signal).** Recorded benchmark trajectories, failed and passed, run through each candidate as a `verdict` and as a `stuck` consult at the points the rules of §3.2 would fire. Counted: failed trajectories the advisor flags (recall), passed ones it wrongly flags (harm), findings that name the real fault, scored against the reference patch with an n-gram overlap test so that an advisor that recalls a gold patch is caught. The benchmark's repositories were very likely seen by large models in training (RAGON_SWE_BENCH); a finding that copies the reference patch's lines counts as contaminated and is excluded.
2. **The A/B on the SWE-bench slice,** run as existing nights are: the fixed slice, the fixed seed, the stratification and the paired analysis of RAGON_SWE_BENCH, with these arms: A, no advisor; B, each candidate with both consult kinds; C, each candidate with `verdict` only; E, each candidate with `stuck` only, the verdict off (C and E give each model's gain as verdict and as hint when stuck, A19); D, the control of the main model as its own advisor. The gain as judge of attempts comes from step 3. Same box class, same nights, same runner revision.
3. **Night Shift set.** The stored multi-attempt nights of 2026-11 re-judged by each candidate as a verdict-only pick against chooser v1, for comparison with the 2026-11-30 trial of §0.2.

### 6.4 The pass bar

Written before any run and not moved after (the 1.0 gate rule of 2026-11-06):
- **Harm bar:** the advisor arm is not worse than arm A at p = 0.05 with a 3-instance margin, on the same slice and the same analysis as the existing SWE-bench nights. Every instance resolved in A and not in B where the coder acted on a finding is read by a person; a candidate that breaks correct patches does not ship on by default whatever its total.
- **Benefit bar:** the resolved-rate difference is reported with the paired interval; the candidate ships as the default model only if its interval is above the control D's best, or equal to it with fewer harmful findings. If every interval contains zero, the report says "no measurable difference", the feature stays on by default as the owner decided (A4), the result goes to the owner with the numbers, and only the owner switches the default.
- **Time bar:** the median consult latency is within its limit (§3.5) on at least 9 of 10 real packets, cold start excluded.
- **Reference scale:** the 2026-11-30 trial's +3.4 points with an interval of 0.0 to +8.6 is the size of effect a judge showed on one slice; a candidate is expected to be of that order, and a measured gain far above it is checked for contamination before it is believed.
- **The winner** is the candidate that passes the three bars with the best resolved rate; ties go to the smaller model. The numbers of the SWE-bench slice (instances, seed) are those of the current night, not new ones, so no number is set here.

Requirements:
- **ADV-Q1.** The report contains, per candidate, every row of §6.2 and every arm of §6.3.
- **ADV-Q2.** The contamination check runs on every finding and its result is in the report.
- **ADV-Q3.** The advisor entry is added to the matrix only after the report names a winner that passes §6.4.
- **ADV-Q4.** For each model the report gives its benchmark gain in the three roles of A19: as judge of a night's attempts (against chooser v1), as verdict before finishing (arm B against arm A of §6.3), and as hint when stuck (the `stuck` consults alone, verdict off); each as points on SWE-bench Verified with the paired interval, and the minutes per task each role adds. The 2026-11-30 trial's figures (first attempt 53.4 percent, chooser 67.2, stand-in judge 70.7, ceiling 74.1, on 58 tasks) are the reference for the judge role.

---

## 7. Platforms

| | DGX Spark | Linux AMD | Windows AMD | Windows RTX | Linux RTX | macOS |
|---|---|---|---|---|---|---|
| **Advisor node** (serves the large model) | **yes (0.9.11–0.9.12 pair; 0.9.13 parallel RDMA §20)** | no | **experimental 2 × 128 GB pair in 0.9.13 (§16–§18)** | no | no | **experimental 3 × 64 GB chain in 0.9.13 (§14–§15)** |
| **Session that uses an advisor** (client side: hooks and `ragon advise`) | yes | yes | yes | yes | yes | yes |

The advisor node is a DGX Spark only in 0.9.11: the large models are measured and tuned for its memory and SSD, and no other platform has a gate box with the disk for it. The client side is a hook and an HTTP request, so every node platform's sessions can use one; each platform's gate runs a stub-advisor test of the hooks (ADV-N2, ADV-T1) on its own box class. A session on a Windows or macOS client that cannot run the hook command is reported by `ragon advise --status` and runs as today.

Requirement:
- **ADV-P1.** On each platform's gate box a session with a stub advisor consults, receives the answer and, with the stub made slow, ends its wait at the limit.

### 7.1 Three Macs

`[features] advisor_mac_chain` (off by default) spreads one model over three paired Macs, one stage each. The rules of the pair hold for it: the keys of the pairing, one answer at a time, a healthy advisor only while every stage is. A session that gets no answer goes on and says so in one sentence. Speed and memory are measured later; the switch stays off until 120 recorded answers come back the same. For 0.9.13's experimental opt-in command and floor (#5371), 3 × 64 GB hardware/layer placement (#92), and the 2 × 128 GB Windows AMD experimental pair (#5372, #94, #209), see §14–§18 below and `specs/DREAMFERENCE_RAGON_SERVICE.md` §13.

## 8. Fleet and install

- The advisor box is provisioned as any further DGX Spark in the fleet (RAGON_FLEET): first-boot wizard, `node provision`, pairing. The install adds no software specific to the advisor; the model is the assignment.
- **The owner steps:** done for the start. A fleet DGX Spark serves as the advisor box for now (A20); it stops being a test box for the main model while it serves the advisor, and a further DGX Spark is decided after the measurements. The owner named the three models on 2026-12-08 (A17), so AD0 runs on them; the owner confirms the two or three candidates for AD2, AD6 and AD7 with AD0's numbers in hand. The owner also says how large the box's SSD is, because §4.1's size bound is the disk.
- Nothing is bought, moved or switched by this document.

## 9. Out of scope

- *(0.9.11 single-box draft baseline, superseded in 0.9.12–0.9.13 by §14–§20:)* A linked pair of DGX Sparks serving one model, and any advisor on a node that is not a DGX Spark.
- A hosted advisor (any model on a machine outside the local network).
- The advisor editing files, running commands or acting as a second coder.
- Using the advisor box as an idle-time judge for Night Shift picks inside a dedicated model (replaced, §1.2); a verdict on a finished branch is the same consult as §3.3.
- A `/advisor` slash command and `/review` with a provider override (both need a Codex patch and the patch budget).
- Telling the coder in its prompt that its work will be reviewed; measured separately later, because it may change how the coder works.
- Training or fine-tuning an advisor.

---

## 10. Rows

Phase 0 in the text means rows AD0, AD2 and AD6: the measurements on the advisor box that settle every **[E]** and every starting value the text names with its row. AD0 is the first row (A9): it runs before the model is chosen, and the choice depends on it and on the owner's pick (A8). Its id is AD0 so that the existing ids stay as they were.

Box classes: "DGX Spark gate box" is the advisor box (§8); "Linux build host" builds and tests without a model; "none" is writing.

| Row | What | Depends on | Size (agent-days) | Box | Model |
|---|---|---|---|---|---|
| AD0 | **SSD speed of three candidates, before the model is chosen:** download the three models the owner named from the §6.1 short list (A8, A17: DeepSeek-V4-Pro-0813, GLM-5.2, Kimi K3) one at a time (A18: download, measure, delete from the box, next; a copy kept on the project's model store), load each read from SSD on a DGX Spark, and measure load time, decode seconds per token at batch 1, throughput at batch sizes 1, 2 and 4, prompt reading speed at 8,000, 32,000 and 48,000 tokens, and the SSD read rate observed, cold and warm, each with and without the hot-weight cache (A16) and with the cache's hit rate ("with the cache" here is a measurement-only pin of the most-used weight files in memory; AD11 turns it into the shipped recipe); the numbers go back to the owner beside the short list | the advisor box, the short list (§6.1), the owner's pick of three (A8) | 4 | DGX Spark gate box | mid |
| AD1 | Hard security review of the consult path: what leaves the main node in a packet (user text, diff, tool outputs), the advisor box's channel and its authentication, the advice injected into the coder, the log contents, air-gap behaviour, the sandbox of the advisor's engine | AD3, AD4, AD11 | 2 | Linux build host | strongest; **gates the release** |
| AD2 | Phase 0 on the owner's pick: each picked candidate's memory, page cache, PSI and watchdog behaviour under churn, the disk rule, the Esc check of §3.5, the Codex hook check of §3.1, and the speed rows of §6.2 for a picked candidate AD0 did not measure | AD0, the owner's pick (A8) | 3 | DGX Spark gate box | mid |
| AD3 | Matrix fields `role`, `exclusive`, `mmap_weights_gb`; advertisement of `advisor=1`; pre-flight disk and mapped-size checks; exclusive profile | none | 3 | Linux build host | mid |
| AD4 | `ragon advise` with the hooks, the gate rules, the packet, the schema, fail-open, limits and the log | none | 5 | Linux build host | mid |
| AD5 | Client-side resolution of the advisor, `advisor.level`, `--status`, the status-line message, the warning when a coding session is forced onto the advisor node (ADV-N4) | AD4 | 2 | Linux build host | cheapest |
| AD6 | Offline replay of §6.3, step 1, for each candidate | AD2, AD4 | 3 | DGX Spark gate box | mid |
| AD7 | The model choice: the A/B nights of §6.3, step 2, and the Night Shift set, step 3, with the arms for the three roles of A19 (judge, verdict, hint when stuck; ADV-Q4); the report and the winner among the owner's pick | AD6, AD0, the owner's pick (A8, A17) | 6.5 | DGX Spark gate box | strongest |
| AD8 | The advisor matrix entry of the winner with the hot-weight cache; download and disk rule; the default on; both consult kinds for Night Shift and automations; the Night Shift, automation and benchmark report sections | AD7, AD11 | 2 | Linux build host | mid |
| AD9 | Stub-advisor hook tests on each platform's gate box | AD4 | 3 | Windows AMD box, Mac gate box, DGX Spark gate box | cheapest |
| AD10 | Docs: the user page for the advisor node, `docs/dev/advisor.md`, the spec's status update; the Night Shift cost of `stuck` consults (§3.7) and the warning of §5.4 | AD8 | 1 | none | cheapest |
| AD11 | The hot-weight cache in the engine (A16): the most-used layers and experts pinned in memory, the rest read from SSD on demand, the pinned set's size from AD0's hit rate, inside the memory budget of §4.2 and under the watchdog | AD0, AD3 | 5 | DGX Spark gate box | strongest |

Total about 39.5 agent-days (AD7 grew by 1.5 agent-days on 2026-12-08 for the three roles of A19; 30 before the owner's answers of 2026-12-07; AD0 adds 4 agent-days, AD11 adds 5 agent-days, and AD2 shrinks by 1 agent-day because AD0 takes over its speed measurements). AD0 runs first; AD3, AD4 and AD5 run in parallel with it.

### 10.1 Acceptance

| Row | Accepted when |
|---|---|
| AD0 | for each of the three models: load time, decode seconds per token at batch 1, throughput at each batch size, prompt reading speed at each packet size, and the SSD read rate observed, cold and warm, with and without the hot-weight cache, plus the cache's hit rate; a model that does not load has the reason stated; the short list with these numbers is in front of the owner |
| AD1 | the review's findings are fixed or accepted by the owner in writing; no open finding of high severity |
| AD2 | every candidate of the owner's pick has a load verdict and the §6.2 rows, or a stated reason it was dropped; ADV-M1 holds for each loaded one; the Esc and hook checks have a recorded result |
| AD3 | ADV-N1 and ADV-M2 pass in the suite, with the existing advertisement and pre-flight tests unchanged |
| AD4 | ADV-T1, ADV-T2 and ADV-T3 pass against a stub advisor, including a stub that never answers |
| AD5 | ADV-N2 and ADV-N4 pass; `--status` prints the resolved node and the level |
| AD6 | ADV-Q1 and ADV-Q2 hold for the replay |
| AD7 | the report gives ADV-Q4's three gains per model with intervals and minutes per task, and names a winner by §6.4, or names none and the result goes to the owner, the default staying on (A4) until the owner decides; it records how often a queued consult was skipped (§4.4) |
| AD8 | ADV-Q3 and ADV-T4 hold; a fresh pairing on a second box assigns the model and a consult succeeds |
| AD9 | ADV-P1 passes on every platform's gate box |
| AD10 | the docs build, and the README line and the spec status agree |
| AD11 | with the cache on, decode on a warm cache is faster than without it by the margin AD0 measured, the hit rate is reported, ADV-M1 holds with the pinned set resident, and the watchdog does not fire falsely |

---

## 11. Checked, and not checked

**Read in the repository on 2026-12-07:** that no advisor feature exists in `ragon-rs/` or `dreamference/` (§1.3); the earlier draft's reading of Codex's hook events, timeouts, the live `Stop` hook run and the DGX Spark's memory figures (taken over, not repeated here); the owner's decisions and the 2026-11-30 trial figures in the coordination log.

**Not checked, so Phase 0 (AD0, AD2):** how much slower a model read from SSD is (no measurement exists; AD0); that any candidate loads on SM121 with its weights read from SSD; how much the hot-weight cache gains; every number marked **[E]**; the SSD's read rate; the page cache's behaviour under the watchdog; whether Esc ends a hook wait; the licence text of each candidate.

## 12. Changes to other specs when this is built

- RAGON_NODE: the `advisor=1` record and the `role` field, beside decision 7.
- MODELS: the advisor entry and the new fields.
- RAGON_NIGHT_SHIFT and RAGON_SWE_BENCH: the advisor section of a report and the control arm.
- RAGON_AUTOMATIONS: an automation's run makes both consult kinds and its inbox entry records them (ADV-T4).
- RAGON_FLEET: one line naming the advisor box.

---

## 13. Short-context packet, question-effort rule and streaming comparisons on a Spark pair (#248, with #75)

**Scope:** Tracker `#248` (*Advisor on a Spark pair: finish the short-context and effort-rule comparisons*) and `#75` (*Advisor effort: decide whether the existing question rule should become the default*, merged into `#248`).

### 13.1 What exists today

- **Opt-in switches in `ragon-rs/advise/`:**
  - `[features] advisor_short_context` (`ragon-rs/advise/src/hook.rs:92,130,137-142`, `ragon-rs/advise/src/packet.rs:9-13`, `ragon-rs/advise/src/stream.rs:242`): sends `SHORT_SYSTEM_PROMPT` with only the current task, recent steps and question inside `SHORT_CAP_BYTES = 4096` bytes (`packet.rs:13`), refusing without cutting when the question itself exceeds the cap.
  - `[features] advisor_effort_rule` (`ragon-rs/advise/src/hook.rs:93,131,144-149,474`, `ragon-rs/advise/src/gate.rs:5-7`, `ragon-rs/advise/tests/hooks.rs:637-665`): when `true`, `gate::reasoning_effort` sends `"low"` for short single-lookup questions and `"high"` for reviews, diagnosis and multi-part questions; when `false` (the default), every call sends `"high"` (`ragon-rs/advise/src/client.rs:260,264`).
  - `[features] advisor_stream` (`ragon-rs/advise/src/hook.rs:132,367`, `ragon-rs/advise/src/stream.rs:14,98,193,235`): streams the first-line summary and JSON verdict with `max_tokens: 700` (`hook.rs:389`, `ragon-rs/advise/src/schema.rs:4,50`) and aborts both stages on `Alt+S`.
- **Quality harness and 2026-12-27 partial receipt (`scripts/advisor_quality/`):** `kit.json`, `run.py`, `spark.py`, `verdict.py` and `RULE.md` run paired comparisons on a two-box DGX Spark pair. The 2026-12-27 night (`kit` `aabe0257...`) completed `136` hard pairs for short vs full context (`129` vs `79` right; `49` of `136` full-context answers truncated at 700 tokens vs `2` short-context; median wait `10.6 s` vs `57.2 s`) and `64` easy pairs for effort-rule vs always-high (`64` vs `62` right; median wait `20.8 s` vs `28.1 s`), plus `5 + 5` streaming timing runs (median first word `1.0 s` before end) and a `PASS` on stop-cancellation with `advisor_stream = true` (`0.01 s` front exit, both GPUs idle `3–13 s`; the switch-off stop sample was `VOID` because pre-stop telemetry did not capture both GPUs busy). The current sealed kit holds only `160` hard and `80` easy prompts, short of the `200`-pair rule per comparison.

### 13.2 What is built

1. **Extended sealed prompt sets (`scripts/advisor_quality/`):** Add distinct, non-overlapping hard and easy prompts so the sealed kit supports at least `200` paired hard questions (adding `>= 64` fresh hard pairs beyond the `136` recorded) and `200` paired easy questions (adding `>= 136` fresh easy pairs beyond the `64` recorded), hashed in `kit.json` before any box booking.
2. **Paired completion run on the same DGX Spark pair:** Run the remaining `64` hard pairs (`advisor_short_context` vs full packet) and `136` easy pairs (`advisor_effort_rule` vs always-`high`) under the identical paired protocol, checkpoint, engine digest and 700-token answer cap, recording per-pair right/wrong score, prompt tokens, time to first word, total wait and 700-token truncation count.
3. **Receipts and default decision (`#248`, `#75`, `#74`, `#73`):**
   - Preserve the 2026-12-27 streaming first-word table and `advisor_stream = true` stop-cancellation `PASS` while keeping the switch-off stop sample explicitly marked `VOID` in the summary linked to `#73`.
   - Compute the 200-pair verdicts for short context (`#74`) and effort rule (`#75`). Keep easy-question short-context rows (`0` of `64` right because the file-naming diff is omitted by design) reported separately and excluded from the hard-question short-context verdict.
   - Apply the owner's benchmark law (§0.4) to the `#75` default decision (**OQ1**, §21): no second Rust implementation is built; `advisor_effort_rule` and `advisor_short_context` remain `false` by default until the 200-pair run shows no quality loss **and** an advisor-on benchmark slice (or explicit owner decision on the 200-pair + truncation receipt) confirms SWE-bench Verified and Ask scores do not drop.

### 13.3 What a user sees, defaults and limits

- **User-visible behaviour:** Unchanged while defaults stay `false` (every consult sends the full packet at `"high"` effort). Users opting into `advisor_effort_rule = true` under `[features]` in `~/.config/dreamference/config.toml` send short single-lookup questions at `"low"` effort and all other consults at `"high"`. If `advisor_effort_rule` is promoted to `true` after passing §13.2, short lookups speed up automatically and setting `advisor_effort_rule = false` restores always-`"high"`.
- **Defaults:** `advisor_short_context = false`, `advisor_effort_rule = false`, `advisor_stream = false` (`ragon-rs/advise/src/hook.rs:130-132`).
- **Limits:** `200` distinct completed pairs required per judged verdict; `SHORT_CAP_BYTES = 4096` bytes (`packet.rs:13`); `max_tokens = 700` (`hook.rs:389`), with cut answers scored wrong.

### 13.4 What happens when a part fails

| Failure | Behaviour |
|---|---|
| Sealed kit has duplicate prompt IDs/texts or < 200 distinct items per class | `prepare.py` / `verdict.py` refuses before booking or scoring; exit non-zero |
| Run stopped by window clock before 200 pairs complete | Completed pairs are scored; verdict stays `OPEN`; defaults stay `false` |
| Checkpoint, engine binary or protocol differs between baseline and extension | `verdict.py` refuses to pool the segments and names the mismatch |
| Displaced coding model server fails health or memory-guard check on restore | `lease.py` / `spark_box.py` keeps work artifacts intact, logs the unrecovered box and exits non-zero |

### 13.5 Numbered tests to write first

- **ADV13.1.** Kit-sealing test (`scripts/advisor_quality/`) verifies the extended manifest contains `>= 200` distinct hard and `>= 200` distinct easy prompts with zero ID or normalized-prompt overlap between initial and extension files, and fails on any tampered SHA-256.
- **ADV13.2.** Segment-pooling test (`scripts/advisor_quality/verdict.py`) verifies baseline (`136` hard, `64` easy) and extension receipts merge only when checkpoint, engine digest, token limit and prompt hashes match, and return `OPEN` at `199` pairs and a closed verdict at `200`.
- **ADV13.3.** Truncation and stratification test verifies answers cut at `700` tokens count as wrong, reports median first-word time, median total wait and truncation counts per arm, and keeps easy-question short-context rows out of the hard-question verdict.
- **ADV13.4.** Stop-sample reporting test verifies the summary outputs `PASS` for `advisor_stream = true` cancellation and `VOID` (never `PASS` or omitted) when pre-stop readings lack dual-GPU busy samples.
- **ADV13.5.** Hook effort-routing test (`ragon-rs/advise/tests/hooks.rs`) verifies `advisor_effort_rule = false` sends `"high"` for every prompt and `advisor_effort_rule = true` sends `"low"` for short single lookups and `"high"` for multi-part or review prompts.
- **ADV13.6.** Default-stability test asserts `Env::new` (`ragon-rs/advise/src/hook.rs:130-132`) keeps `short_context == false` and `effort_rule == false` unless updated together with a committed 200-pair + benchmark receipt and matching docs.

---

## 14. Experimental three-Mac advisor opt-in command, off-by-default isolation and release floor (#5371)

**Scope:** Tracker `#5371` (*advisor: three Macs ship as experimental in 0.9.13: one command turns it on, off by default*). Stage service execution, hidden `_ragon` account, 8-digit pairing code and link selection are specified in `specs/DREAMFERENCE_RAGON_SERVICE.md` (`r13/spec-ragon-service` at `d7cd7628c2`, §13.1–§13.6, `#5437`) and linked here without repetition.

### 14.1 What exists today

- `AdvisorCommand.chain_enabled` (`dreamference/cli/advisor_command.py:80-82`) reads `[features] advisor_mac_chain` (default `False`, `dreamference/advisor/env.py:38`). While `False`, `ragon-admin advisor setup` rejects `--machines` (`dreamference/cli/advisor_command.py:185-203`), the launcher registers no chain hooks (`ragon-rs/advise/src/hook.rs:172-176`), and `status` contacts no peer (`dreamference/cli/advisor_command.py:90-102`).
- No landed CLI command toggles `advisor_mac_chain`: users must edit `~/.config/dreamference/config.toml` by hand (`docs/terminal/advisor-three-macs.md:13-18`), and that page still uses the `(preview)` heading (`docs/terminal/advisor-three-macs.md:1`) without naming an opt-in command. (Branch `r12/advisor-experimental` at `174be24025` drafted `ragon-admin advisor experimental {on,off}`.)

### 14.2 What is built

1. **Single explicit command (`ragon-admin advisor experimental {on,off}`):**
   - Shared subcommand across macOS (`#5371`) and Windows (`#5372`, §16). On macOS (`sys.platform == "darwin"`), `on` sets `advisor_mac_chain = true` under `[features]` in the user's `~/.config/dreamference/config.toml`, and `off` sets `advisor_mac_chain = false`.
   - Updates the user settings file atomically under a file lock (so two simultaneous invocations never drop a write) while preserving existing TOML sections, comments and file mode, and **never** writes into a repository's `dreamference.toml` or `dreamference.json`.
   - Refuses `off` while an advisor stage is installed on the Mac, printing the `ragon-admin advisor remove` command and changing nothing.
2. **Documentation and site wording:** `docs/terminal/advisor-three-macs.md` and `docs/terminal/advisor.md` call the three-Mac advisor **experimental**, show `ragon-admin advisor experimental on` and `ragon-admin advisor experimental off`, and make **no speed claim** on the docs site or marketing pages.
3. **Three-part release floor (all three required, or `#5371` stays out without delaying 0.9.13):**
   - Clean install and `ragon-admin advisor remove [--purge]` using the non-root system-service stage (`specs/DREAMFERENCE_RAGON_SERVICE.md` §13.1–§13.4, `#5437`); the root relay never lands.
   - Installed-package off-state isolation: a user who never runs `experimental on` is completely untouched (no hook registered, no route or port opened, no service plist or state file written, no existing command output altered).
   - At least one installed run with the real weights answers on three real Macs (§15, `#92`).

### 14.3 What a user sees, defaults and limits

- **`ragon-admin advisor experimental on` on macOS:** prints one warning naming `~/.config/dreamference/config.toml`, containing the word **`experimental`** (*"It is experimental: it is still being tested, and it can fail or change. Turn it on on each of the machines, then set it up. To turn it off: ragon-admin advisor experimental off"*), and exits `0`.
- **`ragon-admin advisor experimental off` on macOS:** prints `"The experimental Advisor on three Macs is off now, in ~/.config/dreamference/config.toml."` (or `"is already off. Nothing was changed."`) and exits `0`.
- **Defaults and limits:** `advisor_mac_chain = false` by default; `sev3`; writes user config only; zero speed claims.

### 14.4 What happens when a part fails

| Failure | Behaviour |
|---|---|
| Run on Linux (no experimental advisor switch) | Prints that experimental advisors exist only for three Macs and two Windows PCs; changes nothing; exits `1` |
| Run in a folder where a repository `dreamference.toml` / `dreamference.json` applies | Refuses to write into a project folder; changes nothing; exits `1` |
| `experimental off` while a stage is still set up on this Mac | Refuses; names `ragon-admin advisor remove`; leaves switch `true`; exits `1` |
| Malformed user `config.toml` or interrupted write | Refuses / aborts temp replacement; original file and permissions remain intact; exits `1` |

### 14.5 Numbered tests to write first

- **ADV14.1.** Default-off test verifies `AdvisorCommand.chain_enabled()` is `False` with no config file, and `ragon-admin advisor setup --machines mac-1 mac-2 mac-3` exits `1` without creating files or network traffic.
- **ADV14.2.** Toggle test on macOS verifies `ragon-admin advisor experimental on` writes `[features] advisor_mac_chain = true`, prints `"experimental"` and the `off` command, exits `0`, and `experimental off` restores `false` while preserving sibling TOML keys, comments and file mode.
- **ADV14.3.** Guardrail refusal test verifies `experimental` exits `1` and writes nothing on Linux, when a repository config file is active in `cwd`, on invalid TOML, and on `off` while `AdvisorService.has_setup()` is true.
- **ADV14.4.** Atomic/concurrent write test verifies two concurrent `FeatureSwitchFile.turn` calls serialize without losing updates and create temp files with the target settings file's exact permissions.
- **ADV14.5.** Installed-package inertness test fails if, with `advisor_mac_chain` off, starting a session or running node/status commands registers a hook in `~/.ragon/hooks.json`, binds port `7611` or `8730`, writes a launchd plist or advisor state file, or changes any command's output.
- **ADV14.6.** Docs and run-script check verifies `docs/terminal/advisor-three-macs.md` states `"experimental"`, names `ragon-admin advisor experimental on` and `off`, makes no speed claim, and `runs/5371.sh` declares `est_minutes=<n>` in its header and exits `0` with `RUN-RESULT issue=5371 result=PASS platform=macos head=<sha> needs=model`.

---

## 15. Three-Mac advisor preview hardware, 48-layer Flash-Next split, memory admission and 120-answer gate (#92)

**Scope:** Tracker `#92` (*advisor engine: preview running across three Mac minis (3 x 64 GB)*). Builds on `specs/DREAMFERENCE_RAGON_SERVICE.md` §13.1–§13.7 (`#5437`: hidden `_ragon` launchd/supervisor service without a relay, 8-digit short-code pairing without SSH, measured link selection and FlatBuffers engine frames) and §14 (`#5371`).

### 15.1 What exists today

- `MAC_CHAIN` in `dreamference/advisor/stage_layout.py:75-84` pins `program="ragon-mac-stage"`, `model="qwen3.8-flash-next-advisor"`, `layers=("0-15", "16-31", "32-47")`, `repo="local-inference-lab/Qwen3.8-Flash-Next-NVFP4"`, `revision="c7905098299b9db92f4fa6814759be6e609632f7"`, `manifest="d0569835fab6199c8011627bab50d10c86f54b020bab2272d5974646fb2573ae"`, `text_only=False`, `drafts=0`, `weights=""`.
- CLI orchestration lives in `dreamference/advisor/service.py:208-233,423-447,644-667`, stage flags/exit codes in `tests/data/mac_stage_options.json`, and the 120-answer gate in `scripts/advisor_answer_gate.py:1-35`, `scripts/advisor_stage_answers.py`, `scripts/advisor_answer_record.py` and `scripts/advisor_gate_prompts.py`.
- `.github/release-engine-macos.json:1-10` currently packages only `ragon-serve` (`7014eb5d68c2`), without `ragon-mac-stage`, and no installed three-Mac run has completed an end-to-end answer yet.

### 15.2 What is built

1. **Hardware target and Thunderbolt topology (owner ruling 2026-12-21 evening, 2026-12-29):**
   - Three Apple Silicon Macs with **64 GB** unified memory each (`192 GB` combined; reference gate hardware: three M5 Pro 64 GB Mac minis, while a fourth Mac mini remains an untouched single-box Mac node; **OQ2**, §21).
   - Connected by default as a **two-cable Thunderbolt chain** (`stage 0 <-> stage 1 <-> stage 2`) using standard TCP/TLS over macOS's Thunderbolt IP bridge first (measured at setup and start per `specs/DREAMFERENCE_RAGON_SERVICE.md` §13.5, `MIN_MBIT_S = 300`, before any custom transport is considered). Terminal tokens and control replies travel back `2 -> 1 -> 0` over the two authenticated hop connections, needing neither a third cable nor host IP routing.
2. **Exact 48-layer placement (`Qwen3.8-Flash-Next-NVFP4`):**
   - Every layer (`0–47`) carries four width-`2,560` BF16 gated residual streams (`4 × 2,560 × 2 B = 20,480 B` per token row per forward hop; `10 MiB` per hop for a `512`-token prefill chunk) and uses MoE (top-`10`-of-`512` NVFP4 routed experts + shared expert), with `12` Gated DeltaNet layers and `4` Qwen Sparse Attention layers in each 16-layer stage:

| Stage | Machine role | Model components held | Design peak cap | Host reserve floor |
|---|---|---|---:|---:|
| Stage 0 | First Mac (`127.0.0.1:8730` + cluster port) | Token embeddings, `26.8 GiB` NVFP4 n-gram lookup table (unwired local NVMe file with `<= 2 GiB` mapped gather windows, **OQ3**), layers `0–15` (including layer-1 table injection) | `39 GiB` | `>= 16 GiB` free |
| Stage 1 | Middle Mac (`0 -> 1 -> 2` and `2 -> 1 -> 0`) | Layers `16–31` | `37 GiB` | `>= 16 GiB` free |
| Stage 2 | Last Mac | Layers `32–47`, final `hyper_connection_mixer`, RMS norm, output head | `37 GiB` | `>= 16 GiB` free |

3. **Metal memory admission and Darwin pressure guard:**
   - All three stages clamp to `1` session, context `<= 65,536` tokens, prefill chunk `<= 512` tokens, target-only (`drafts = 0`).
   - Each Metal buffer stays `< 38.88 GiB`, and total stage peak must fit inside Metal's recommended max working set, macOS's `48 GiB` wired limit, and live available memory minus `16 GiB`. Before and during load/execution (`specs/DREAMFERENCE_RAGON_SERVICE.md` S13.19), `ragon-mac-stage` checks Darwin `kern.memorystatus_level` and defers/exits `75` on memory pressure.
4. **Signed kit and preview gate:**
   - Ship signed `ragon-mac-stage` in `.github/release-engine-macos.json` with pinned SHA-256.
   - Verify per-stage numerical parity (`0–15`, `16–31`, `32–47` + logits) against the single-machine reference, then pass the **120-answer gate** (`scripts/advisor_answer_gate.py`: `60` prompts × low/high effort = `120` answers matching a single-Mac loopback 3-stage reference over identical shard SHA-256 records and `generation_config.json` stop token `248046`). Because weights and precision are identical across one machine and three, `120/120` equality proves the distributed split; measured load, prefill and decode speeds and peak memory are published as **experimental / preview** figures with **no speed floor** in 0.9.13 (§0.4).

### 15.3 What a user sees, defaults and limits

- **Setup and status:** After `ragon-admin advisor experimental on` (§14), `ragon-admin advisor setup --machines A B C` runs on C, then B, then A with an 8-digit on-screen pairing code (`specs/DREAMFERENCE_RAGON_SERVICE.md` §13.4). `ragon-admin advisor status` lists all three stages and link ways (`§13.6`).
- **Defaults and limits:** Off by default; 3 × 64 GB Apple Silicon Macs; `1` concurrent consult; `65,536` max context; `advisor_drafts` and `advisor_8bit_weights` unsupported on macOS (`dreamference/advisor/env.py:43,56`); desktop stays running (`text_only = False`).

### 15.4 What happens when a part fails

| Failure | Behaviour |
|---|---|
| Mac has < 64 GB RAM, < 16 GiB free headroom, or `kern.memorystatus_level` pressure | Stage exits `75` before wiring weights; setup rolls back and names the memory shortfall |
| Missing `generation_config.json` stop token (`248046`), altered shard hash, or template mismatch | `ragon-mac-stage` (`exit 5`) / `advisor_answer_gate.py` refuses before running questions |
| Any of the three Macs drops, lags past `MIN_MBIT_S = 300` without fallback, or mismatches version/split | Chain reports unhealthy; active session fails open in one sentence (`"The advisor did not answer, so this session goes on without advice."`); live stages keep weights and rejoin when peer returns |

### 15.5 Numbered tests to write first

- **ADV15.1.** `MAC_CHAIN` layout & manifest test verifies `layers == ("0-15", "16-31", "32-47")`, stage-local shard mapping (embeddings + n-gram table on stage 0, mixer/norm/head on stage 2), `drafts == 0`, `weights == ""`, `text_only is False`, and a non-null pinned manifest digest.
- **ADV15.2.** Metal admission & pressure test verifies stage 0 (`<= 39 GiB` with unwired NVMe table windows) and stages 1–2 (`<= 37 GiB`) enforce `< 38.88 GiB` per buffer, `>= 16 GiB` headroom, `1` session and `<= 65,536` context, and exit `75` when `kern.memorystatus_level` reports pressure.
- **ADV15.3.** Three-range Metal kernel parity test checks four-stream (`4 × 2,560` BF16) prefill and decode outputs for layers `0–15` (with layer-1 table injection), `16–31` (12 DeltaNet + 4 Qwen Sparse Attention + top-10-of-512 NVFP4 MoE), and `32–47` + final `hyper_connection_mixer` + logits against the pinned reference.
- **ADV15.4.** Relayed chain & middle-stage drop test (`tests/test_mac_stage_options.py`, `ragon-rs/advise/tests/chain.rs`) verifies `0 -> 1 -> 2 -> 1 -> 0` streaming without a `2 -> 0` socket, clean one-sentence session fail-open when stage 1 or stage 2 disconnects, and automatic reconnect.
- **ADV15.5.** `advisor_answer_gate.py` provenance test (`tests/test_advisor_answer_gate.py`) verifies `exit 0` on 120 identical answers, `exit 1` on any token/gap/digest mismatch, refusal on missing `.record.json` or stop token `248046`, and `--minutes` resume with shard re-hashing.
- **ADV15.6.** macOS engine manifest test asserts `.github/release-engine-macos.json` pins `ragon-mac-stage` SHA-256 alongside `ragon-serve`.
- **ADV15.7.** Native three-Mac run (`runs/92.sh`) installs the kit on three 64 GB Macs, passes the 120-answer gate, records load/prefill/decode timings and memory peaks, and verifies clean `advisor remove` (`RUN-RESULT issue=92`).

---

## 16. Experimental Windows advisor pair opt-in, peer discovery, link probe, uninstall cleanup and release floor (#5372)

**Scope:** Tracker `#5372` (*advisor: the Windows pair ships as experimental in 0.9.13: one command turns it on, off by default*).

### 16.1 What exists today

- `[features] advisor_windows_pair` defaults to `false` (`dreamference/cli/advisor_command.py:85-87,107`, `dreamference/advisor/env.py:35`). Behind it sit `AdvisorService._windows_setup` (`dreamference/advisor/service.py:770-895`), `WindowsServiceManager` (`dreamference/advisor/windows_service_manager.py:50-400`), `ragon.exe node advisor-stage` (`ragon-rs/supervisor/src/advisor_stage.rs`), and `WindowsPairSource` (`dreamference/advisor/windows_pair_source.py:29`).
- Six product faults prevented an installed Windows pair from answering on 2026-12-29:
  1. No landed `experimental {on,off}` CLI command, and `docs/terminal/advisor.md:14` plus disabled CLI text still say Windows has no advisor.
  2. `NodeBrowser` (`dreamference/node/node_browser.py:189,217`) runs `avahi-browse` only (absent on Windows), and `AdvisorPair.address` (`dreamference/advisor/pair.py:47-50,65-67`) lacks a dual-stack (IPv4 + IPv6) retry across the ~`9 s` Windows name-lookup wakeup pause.
  3. `SshLinkProbe._stream` (`dreamference/advisor/ssh_link_probe.py:51-56`) starts its timer before spawning `ssh`, charging Windows OpenSSH login latency against the `64 MiB` transfer (`239–251 Mbit/s` measured on `1 Gbit/s` wired Ethernet vs `MIN_MBIT_S = 300`).
  4. `ragon node pair` (`ragon-rs/src/node.rs:2304`) lacks a hard non-interactive timeout and hung for 10 minutes when SSH had no console.
  5. `install.ps1 -Uninstall` (`install.ps1:1639-1705`) leaves pair records, lock files (`~/.ssh/.ragon-advisor.lock`, `link.lock`), known-hosts tags, stage folders/ACLs and service artefacts when `advisor remove` was not run first (`#5402`), and reinstall over kept data fails if the node was never healthy (`#5004`).
  6. `.github/release-engine-windows.json:1-24` still pins `0.9.11` (`7014eb5d68c2`) without `ragon-advisor-packed.exe`, `#4914` or `#5313`.

### 16.2 What is built

1. **One-command opt-in/out (`ragon-admin advisor experimental {on,off}`):** Same command and locked atomic user-config writer as §14. On Windows (`sys.platform == "win32"`), toggles `[features] advisor_windows_pair` in the user's `config.toml`, prints `"experimental"` and the `off` command, refuses `off` while a stage or offer is set up, and updates `docs/terminal/advisor.md`, `docs/dev/advisor.md` and disabled CLI output to say **experimental** and name the command (no speed claim on the site).
2. **Windows peer discovery and dual-stack wakeup retry:** Resolve paired Windows peers without `avahi-browse` across **both IPv4 and IPv6** (preserving IPv6-only overlay names as well as LAN mDNS/DNS names), retrying transient name-resolution misses across a `15 s` window (`3–5` attempts with short backoff) and reporting `"is not on the network"` only after retry exhaustion while keeping distinct messages for authentication or command refusal.
3. **Transfer-only link measurement:** `SshLinkProbe._stream` starts the throughput clock on the **first payload byte** returned by `advisor-probe` (excluding SSH process spawn and login handshake) while keeping total wall time bounded by `TIMEOUT_S = 120` (until service step E10 switches Windows to the direct TLS probe of `specs/DREAMFERENCE_RAGON_SERVICE.md` §13.5 / §13.7).
4. **Bounded `ragon node pair`:** Enforce non-interactive SSH options (`BatchMode=yes`, `ConnectTimeout=10`) and an overall `60 s` step deadline in `ragon node pair` so missing-console or unreachable peers fail cleanly within `60 s`.
5. **Complete `-Uninstall` and reinstall over unhealthy data (`#5402`, `#5004`):** `install.ps1 -Uninstall` stops and deletes `RagonAdvisor` (if present), revokes setup's two model-folder ACL lines (`0x120081`, `0x1200a8`), removes firewall rule `Ragon-Advisor-Link`, `%SystemRoot%\RagonAdvisor`, `~/.ssh/.ragon-advisor.lock`, advisor state/link locks and pairing tags even when `advisor remove` was never run, and allows clean reinstall over kept data when the prior node never reached healthy status.
6. **Pinned Windows engine and three-part floor:** Update `.github/release-engine-windows.json` to pin `ragon-advisor-packed.exe` with `#4914` and `#5313`. Enforce the same three-part floor as §14 (clean install/remove/uninstall, installed off-state inertness test, and one installed run with real weights answering on two Windows AMD PCs via self-contained `runs/5372.ps1`).

### 16.3 What a user sees, defaults and limits

- **When off (default):** Any `ragon-admin advisor` command on Windows (except `stop`, `status`, `remove` cleaning up an old setup, and `experimental on`) states that the two-PC Windows advisor is experimental and off by default, names `ragon-admin advisor experimental on`, and writes nothing.
- **When on:** `ragon-admin advisor experimental on` prints `"experimental"` and the `off` command; administrator PowerShell setup (`--half 0 --peer SECOND`, `--half 1 --peer FIRST`, `--half 0 --peer SECOND`) pairs, probes at `>= 300 Mbit/s`, registers `RagonAdvisor`, and serves stage 0 on `127.0.0.1:8730`.
- **Defaults and limits:** `advisor_windows_pair = false` by default; `sev3` (release never waits if floor missed); `MIN_MBIT_S = 300`; `60 s` `ragon node pair` deadline; `15 s` lookup retry window; `15 min` stage load deadline.

### 16.4 What happens when a part fails

| Failure | Behaviour |
|---|---|
| First-byte transfer rate `< 300 Mbit/s` | Setup refuses before download or service registration and prints measured Mbit/s and RTT |
| Peer name unreachable after `15 s` dual-stack retry | Setup reports peer `"is not on the network"`; authentication/command refusals report their exact refusal instead |
| `ragon node pair` hangs on console prompt or silent host | Terminates at `60 s`, rolls back any staged key line, exits non-zero |
| `install.ps1 -Uninstall` after partial/failed advisor setup | Deletes service, firewall rule, `%SystemRoot%\RagonAdvisor`, locks and pair tags without requiring prior `advisor remove` |

### 16.5 Numbered tests to write first

- **ADV16.1.** Windows toggle test verifies `ragon-admin advisor experimental on|off` updates `[features] advisor_windows_pair` in the user config only, prints `"experimental"` and the undo command, and refuses `off` while a Windows stage or offer exists.
- **ADV16.2.** Windows installed-package inertness test fails if the off state creates `%SystemRoot%\RagonAdvisor`, `RagonAdvisor` service, `Ragon-Advisor-Link`, `~/.ssh/.ragon-advisor.lock`, or `~/.ragon/hooks.json` entries, or answers `advisor-*` node requests (`ragon-rs/vectors/advisor/node-requests.json`).
- **ADV16.3.** Dual-stack peer lookup & retry test (`dreamference/advisor/pair.py`, `dreamference/node/node_browser.py`) verifies resolution of IPv4 LAN and IPv6-only overlay peers without `avahi-browse`, retry recovery across a `9 s` pause, and distinct messages for network absence vs refusal.
- **ADV16.4.** `SshLinkProbe` first-byte timing test (`dreamference/advisor/ssh_link_probe.py`) verifies a `2 s` SSH login delay followed by a `1 Gbit/s` `64 MiB` payload reports `>= 800 Mbit/s` (passing `300 Mbit/s`) while respecting `TIMEOUT_S = 120`.
- **ADV16.5.** `ragon node pair` deadline test (`ragon-rs/src/node.rs`) verifies a stalled or prompt-blocking SSH peer fails cleanly within `60 s` with zero leftover staged keys.
- **ADV16.6.** Windows `-Uninstall` & unhealthy-reinstall test verifies uninstall after an unfinished setup removes `%SystemRoot%\RagonAdvisor`, locks, ACL markers, firewall rule and known-hosts tags (`#5402`), and reinstall over kept data from a never-healthy node succeeds (`#5004`).
- **ADV16.7.** Windows release-pin test verifies `.github/release-engine-windows.json` lists `ragon-advisor-packed.exe` with SHA-256 from an engine commit containing `#4914` and `#5313`.
- **ADV16.8.** Self-contained native proof script `runs/5372.ps1` (carrying `est_minutes=<n>` in its header) verifies installed binary digest against `HEAD`, turns `experimental on`, sets up the two-PC pair itself without relying on pre-existing setup state, requires local stage 0 (`127.0.0.1:8730`) to answer a known prompt with real weights matched on exact token boundaries (never loose substring matching), removes cleanly, and emits `RUN-RESULT issue=5372 result=PASS platform=windows head=<sha> needs=two-nodes`.

---

## 17. Windows two-by-128 GB HIP advisor engine, mixed NVFP4/I8 weight pack and memory admission (#94)

**Scope:** Tracker `#94` (*advisor engine: preview running across two Windows AMD machines (2 x 128 GB)*). Shares the cross-platform engine link of `specs/DREAMFERENCE_RAGON_SERVICE.md` (`r13/spec-ragon-service` at `d7cd7628c2`, §13.7), uses the experimental switch and installer lifecycle of §16 (`#5372`), and gates default weight-pack promotion on §18 (`#209`).

### 17.1 What exists today

- `WindowsPairPlan` (`dreamference/advisor/windows_pair_plan.py:96-237`), `WindowsPairStorage` (`dreamference/advisor/windows_pair_storage.py:35-130`), `WindowsPairPacker` (`dreamference/advisor/windows_pair_packer.py:28-200`), `WindowsPairSource` (`dreamference/advisor/windows_pair_source.py:29-144`), `WindowsPairPins` (`dreamference/advisor/windows_pair_pins.py:33-61`), `WindowsPairLoader` (`dreamference/advisor/windows_pair_loader.py:27-78`), `WindowsPairBox` (`dreamference/advisor/windows_pair_box.py:25-115`), and `dreamference/advisor/data/windows_pair_manifest.json` define the on-box `ragon-advisor-nvfp4-i8-v2` pack for `nvidia/GLM-5.3-Flash-NVFP4` (`1d00738646...`), split `0–23` (half 0, `88.7 GB` packed) and `24–44` (half 1, `88.2 GB` packed, omitting vision and draft layer 45).
- `ragon.exe node advisor-stage` (`ragon-rs/supervisor/src/advisor_stage.rs`) runs `ragon-advisor-packed.exe` under `NT SERVICE\RagonAdvisor` and refreshes `state.json` every `2 s`.
- On 2026-12-29 (branches `#4914`, `#3152`, `#5313`), two Ryzen AI Max+ 395 128 GB Windows 11 machines loaded both halves and answered over the encrypted wired-switch link at `0.86 s/tok` (down from `7.7 s/tok`); landing the pinned HIP binary, confirming W4A4 layer-0 rounding tolerances (`#205`), and completing the full chain and quality nights (`#4945`, `#209`) remain.

### 17.2 What is built

1. **Two-machine HIP split and memory budget (2 × 128 GB Ryzen AI Max+ 395, Windows 11):**
   - Each machine exposes a **96 GiB** dedicated GPU carve-out via DXGI (`84 GiB` usable ceiling after a mandatory **12 GiB** dedicated GPU reserve) plus `~32 GiB` host OS RAM (preserving `>= 10 GiB` free host RAM and `>= 10 GiB` Windows commit headroom).
   - Pure I8 conversion of all rank-2 BF16 matrices (`84.83 GiB` front / `84.14 GiB` back) overflows `84 GiB`. Therefore (**OQ4**, §21, matching `WindowsPairStorage.four_bit` in `windows_pair_storage.py:39`), routed experts keep checkpoint NVFP4, rank-2 BF16 `self_attn.*.weight` and `mlp.shared_experts.*.weight` tensors pack to block-scaled 4-bit (NVFP4 nibbles + E4M3 per-16 scale + F32 tensor scale, saving `1.65 GB` front / `1.47 GB` back), remaining rank-2 BF16 matrices pack to I8 + F32 row scale, and norms/convs/biases stay exact:

| Half | Components | Packed disk | Projected GPU peak | Required ceilings & reserves |
|---|---|---:|---:|---|
| Half 0 (PC 1) | Embeddings + layers `0–23` (`127.0.0.1:8730` + cluster port) | `88.7 GB` | `83.67 GiB` | `>= 96 GiB` DXGI dedicated, `>= 12 GiB` dedicated reserve, `>= 10 GiB` free host RAM, `>= 10 GiB` commit headroom |
| Half 1 (PC 2) | Layers `24–44` + final RMS norm + output head (port `7611` until step E10) | `88.2 GB` | `83.15 GiB` | Same on PC 2; `1` session, `<= 65,536` context, `<= 512` chunk, `drafts = 0` |

2. **Streaming shard download and deterministic local packing (`WindowsPairSource`):** Each PC downloads the `33` checkpoint files (`204.5 GB`) one file at a time (`<= 8.95 GB` largest shard), checks its pinned SHA-256, packs this PC's half with PyTorch (`<= 5 GB` host RAM), verifies each output file against `windows_pair_manifest.json`, and deletes the upstream shard before fetching the next (`< 100 GB` free disk required).
3. **Bounded HIP staging upload and fused kernels (`#205`, `#4477`, `#4914`, `#5313`):**
   - Size and recycle the pinned host-to-GPU upload staging window strictly inside its declared cap (eliminating `#4477`'s `~6.3 MiB` overrun above `64 MiB`), with zero spill into shared system GPU memory and zero resident BF16 expansion.
   - Dispatch row-scaled I8 GEMV/GEMM and block-scaled NVFP4 HIP kernels (`#5313`), validating half-0 (`0–23`) and half-1 (`24–44`) outputs against same-pack reference fixtures within declared W4A4 activation-rounding tolerances (`#205`, `#206`).
4. **Wired-switch link and preview bar:** Use the existing wired Ethernet switch (`32,864` application B/token, `16 MiB` per 512-token chunk, verified non-limiting in `#207`; no USB4 cable required unless later stage speeds make 1 GbE a bottleneck). Pass the 120-answer gate and paired quality night (§18, `#209`), and publish measured speed and memory peaks under the **experimental / preview** label with **no minimum speed bar**.

### 17.3 What a user sees, defaults and limits

- **User-visible behaviour:** Behind `ragon-admin advisor experimental on` (§16). `ragon-admin advisor status` reports `Windows service: running`, per-stage readiness, and `"Sessions can continue without advice"` when degraded; disconnected consults print `"The advisor did not answer. Continuing without advice."` and continue without blocking.
- **Defaults and limits:** Off by default; 2 × 128 GB Windows 11 AMD PCs with `96 GiB` BIOS UMA carve-out; `~100 GB` free disk; `1` session; `65,536` context; no drafts (`advisor_drafts` ignored with a notice).

### 17.4 What happens when a part fails

| Failure | Behaviour |
|---|---|
| DXGI dedicated `< 96 GiB` (e.g., 64 GiB BIOS carve-out), dedicated reserve `< 12 GiB`, host RAM `< 10 GiB`, or commit shortfall | `WindowsPairBox.refusal` / engine exits `75` before GPU load and prints exact MiB shortfall plus BIOS or pagefile guidance |
| Checkpoint or packed shard SHA-256 mismatch, or missing PyTorch before download | `WindowsPairSource` stops before starting the service; completed verified packed shards stay for resume |
| Stage 1 unreachable for `60 s` during half-0 setup, or stage fails to load within `15 min` | Setup stops `RagonAdvisor`, keeps registration for retry, reports the exact table reason (`WindowsStageLoad`), exits `1` |
| Link drops mid-answer | Active consult fails open at once; stage 0 reconnects automatically when stage 1 returns |

### 17.5 Numbered tests to write first

- **ADV17.1.** Plan & budget test (`dreamference/advisor/windows_pair_plan.py`, `windows_pair_storage.py`) verifies half-0 (`<= 83.67 GiB`) and half-1 (`<= 83.15 GiB`) peaks leave positive margin under `84 GiB` at `65,536` context and `512` chunk, while pure-I8 without 4-bit `self_attn`/shared-expert matrices fails admission.
- **ADV17.2.** Deterministic packer & resume test (`windows_pair_packer.py`, `windows_pair_source.py`) verifies packed shards match `windows_pair_manifest.json` hashes, reject malformed scales or reserved names, bound scratch disk to one upstream shard (`<= 8.95 GB`), and resume after mid-pack interruption.
- **ADV17.3.** DXGI / host / commit pre-flight test (`windows_pair_box.py`) verifies refusal on `< 96 GiB` dedicated VRAM, `< 12 GiB` free dedicated VRAM, `< 10 GiB` free host RAM, and commit-limit shortfall (including `_page_file_advice` output).
- **ADV17.4.** HIP upload-cap & half-parity test verifies pinned upload staging never exceeds its declared window across all shard shapes (`#4477`, `#4914`), performs no resident BF16 expansion, and matches same-pack half-0 (`0–23`) and half-1 (`24–44`) reference outputs within declared W4A4 tolerances (`#205`, `#206`, `#5313`).
- **ADV17.5.** `state.json` instance-binding test (`windows_pair_files.py`, `windows_stage_load.py`) verifies setup and `status` reject stale (`> 10 s` by `GetTickCount64`), partial, or recycled-PID `state.json` reports.
- **ADV17.6.** Link-loss & auto-reconnect test (`ragon-rs/supervisor/tests/advisor_stage_windows.rs`) verifies dropping stage 1 mid-answer fails open cleanly without wedging stage 0 and recovers on the next question once stage 1 listens again.
- **ADV17.7.** Native two-PC proof (`runs/94.ps1`) verifies DXGI admission, full packed-half load on two 128 GB Windows AMD machines, encrypted wired-switch answers, and recorded peak VRAM/RAM and tok/s (`RUN-RESULT issue=94`).

---

## 18. Windows compact weight pack quality night, 120-answer gate and default-pack promotion (#209)

**Scope:** Tracker `#209` (*advisor Windows pair 94-G: paired quality night for 8-bit weights and the 120-answer gate*).

### 18.1 What exists today

- `WindowsPairPins.release()` (`dreamference/advisor/windows_pair_pins.py:43-61`) pins `dreamference/advisor/data/windows_pair_manifest.json` (`ragon-advisor-nvfp4-i8-v2`), while `[features] advisor_windows_pair` is `false` by default (`dreamference/advisor/env.py:35`) and `[features] advisor_8bit_weights` (`env.py:17,42,56`) is `False` (`FAST_PAIR = False`).
- All `600` 16-bit Spark reference answers (`program 8765b6d5...`, checkpoint `306f8e018eae07cb`, plus `10` determinism repeats) are recorded and sealed (`MANIFEST` `d8699950...`, 25 entries). While pure 8-bit weights on Spark passed a `385`-pair night (`344` vs `348` right, one-sided McNemar `p = 0.2706`, net loss `1.0 % < 3 %`), the Windows mixed NVFP4/I8 pack (§17, **OQ4**) has not yet run either the Windows 120-answer split gate or the 600-question paired quality night.

### 18.2 What is built

1. **Opt-in until both gates pass (owner ruling 2026-12-22 13:52Z & benchmark law §0.4):** The compact Windows weight pack (`ragon-advisor-nvfp4-i8-v2`) remains opt-in (behind experimental `advisor_windows_pair`, §16) and never becomes a non-experimental default until the exact pinned digest (`WindowsPairPins.release().manifest_sha256`) passes **Gate 1** and **Gate 2** on the Windows AMD pair:
   - **Gate 1 — Same-pack 120-answer split gate (`scripts/advisor_answer_gate.py`):** `120` recorded answers (`60` prompts × low/high effort) from the two-PC Windows pair over the encrypted link must match `120` of `120` against the reference computed from the **exact same mixed pack digest**, proving the two-box HIP split and network hand-over introduce zero divergence.
   - **Gate 2 — 600-question paired quality night against the 16-bit Spark reference (`scripts/advisor_quality/`):** On the sealed `600`-question set (`MANIFEST` `d8699950...`, code + MMLU-Pro + 10k–40k long-context prompts), the Windows mixed pack must show **no quality loss** against the 16-bit Spark reference under the pre-registered paired McNemar test (one-sided `p >= 0.05` and net loss `< 3.0 %`, with truncated or unparseable answers scored wrong). Under §0.4, token-for-token identity against 16-bit Spark is not required because the pack re-quantizes weights; benchmark/quality parity decides (and leaving experimental/preview for default-on general availability in a later release requires an advisor-on benchmark check showing no benchmark regression).
2. **Strict stage ordering and digest invalidation:** The runner (`prepare -> trial -> gate -> night -> collect`) refuses `night` unless `gate` exited `0` on the identical `manifest_sha256` and engine binary digest. Any later change to `WindowsPairStorage`, `WindowsPairPacker`, `windows_pair_manifest.json` or output-affecting HIP rounding/dequantization kernels invalidates the receipt and requires repeating both gates before promotion.
3. **Measured docs publication:** Upon `PASS`, record cold/warm load peaks (DXGI dedicated MiB, host RAM MiB, commit MiB) and measured prefill/decode speeds on the Windows preview docs page and `docs/dev/advisor.md` (no speed floor required).

### 18.3 What a user sees, defaults and limits

- **Before `#209` passes:** Windows pair is opt-in experimental (`ragon-admin advisor experimental on`), and docs state that quality/speed measurements are pending.
- **After `#209` passes:** The verified `ragon-advisor-nvfp4-i8-v2` pack is the default weight format of the Windows advisor setup (no extra weight-format switch needed), and docs display the measured Preview speeds and memory peaks.
- **Defaults and limits:** Non-default until Gate 1 (`120/120` same-pack) and Gate 2 (`600` pairs, one-sided McNemar `p >= 0.05`, net loss `< 3.0 %`) pass on the exact `manifest_sha256`.

### 18.4 What happens when a part fails

| Failure | Behaviour |
|---|---|
| Sealed 600-answer reference `MANIFEST` damaged, < 600 rows, or fewer than 10 repeat checks | `prepare` refuses before booking or loading the Windows pair; exits non-zero |
| Gate 1 (`120` answers) differs on any answer (`exit 1`) or is incomplete (`exit 2`) | Harness stops before `night`; pack stays opt-in; divergence goes back to `#205`/`#206` |
| Gate 2 (`600` pairs) shows net loss `>= 3.0 %` or one-sided McNemar `p < 0.05` | Verdict `LOSS`; pack does not become default; escalates to `#203` pack revision or owner |
| Pack manifest SHA-256 changes after a prior `PASS` | Promotion check fails closed until Gate 1 and Gate 2 pass again on the new digest |

### 18.5 Numbered tests to write first

- **ADV18.1.** Sealed 600-reference integrity test verifies the 25-entry `MANIFEST` (`600` Spark 16-bit answers + `10` repeats) passes validation and rejects a mutated answer hash, mismatched program digest, or missing repeat row.
- **ADV18.2.** Gate-before-night enforcement test verifies the `#209` runner refuses `night` when `gate` is missing, exited `1` or `2`, or ran on a different `WindowsPairPins.release().manifest_sha256` or engine SHA-256.
- **ADV18.3.** Digest-invalidation test verifies altering any quantization rule in `WindowsPairStorage` changes `WindowsPairPins.release().manifest_sha256` and invalidates any recorded `#209` `PASS` receipt.
- **ADV18.4.** Paired McNemar & margin scorer test (`scripts/advisor_quality/verdict.py`) verifies exact `p`-value, `3.0 %` net-loss boundary and truncation-as-wrong scoring on deterministic `600`-pair passing and failing fixtures.
- **ADV18.5.** Opt-in guard test verifies the compact Windows pack stays opt-in behind `[features] advisor_windows_pair` whenever no committed `#209` `PASS` receipt matches the current `manifest_sha256`.
- **ADV18.6.** Docs receipt test verifies published Windows load peaks and tok/s figures match a committed `#209` receipt and retain the Preview/Experimental label without unmeasured claims.

---

## 19. Advisor host memory reclaim, display carveout order, consent, rollback and host-safety limits (#5124)

**Scope:** Tracker `#5124` (*advisor boxes: reclaim memory for the model (64K pages, display carveout, weights outside the kernel)*).

### 19.1 What exists today

- **Unprivileged per-start reclaim (`StartMemory.give_back`, `dreamference/advisor/start_memory.py:46-90`):** Runs automatically before every Linux stage load without root or persistent sysctl writes—collapsing leftover fragmented-memory low-watermark raises above `512 MiB` (`RAISE_LIMIT`, `lines 31,68-76`), reading `/proc/sys/vm/lowmem_reserve_ratio` up to twice to clear stale fixed reserves (`lines 27,40,77-85`), and dropping the stopped coding model's files from page cache (`lines 86-88`, ~`20 GB`).
- **Reversible headless boot target (`dreamference/advisor/service.py:288-297,542-586`, `system.py:5-6`, `systemd_host.py:8-30`):** Asks once at a terminal before switching `graphical.target` to `multi-user.target` (~`100 MB` measured gain per box) and restores it on `ragon-admin advisor text-only off` or `advisor remove`.
- **Node host-safety sysctls (`dreamference/vllm_server/host_safety_setup.py:1-55,225-275`, `host_setup_sysctl.py:19-120`, `vllm_server_manager.py:218-223,1763-1772`):** Standard nodes enforce `vm.min_free_kbytes = 1,048,576` (`1 GiB`) and `vm.watermark_scale_factor = 200` (holding `3.4–5.9 GiB` free on a `128 GiB` DGX Spark where `MemTotal` is `121.69 GiB` and `~6.3 GiB` sits in firmware, display carveout, kernel image and `2.00 GiB` of 4K `struct page` records).
- **What the 2026-12-28 DGX Spark trials established:**
  - *Kernel watermark reserve trial:* `vm.min_free_kbytes = 262,144` + `vm.watermark_scale_factor = 10` (with `earlyoom` and PSI watchdog kept active) immediately raised `MemAvailable` by **`~6.05 GiB`** (`110.9 -> 117.0 GiB`), letting `16-bit + 3 drafts` load and answer `10k` and `40k` prompts (`<= 1.44 %` 10 s PSI, zero kills), but narrows a host-safety reserve and was reverted pending owner approval and multi-hour soak.
  - *64K pages:* `CONFIG_ARM64_4K_PAGES=y` is compile-time fixed on `7.0.0-1028-nvidia` (no boot switch, no `OPTIMIZE_VMEMMAP`); Ubuntu's `linux-image-nvidia-64k` exists only on `6.8`.
  - *Outside-the-kernel `mem=40G`:* Hid `87.45 GiB` and freed `1.36 GiB` of `struct page` records while visible-RAM CUDA worked, **but** NVIDIA's driver does not map hidden RAM in the IOMMU—CUDA access would require turning GPU DMA isolation off.

### 19.2 What is built

1. **Ordered memory-reclaim ladder and token accounting (owner ruling 2026-12-28):**
   - **First — Headless display carveout resize/reclaim:** Before any kernel build or `mem=` change, implement and measure our own clean-room, reversible display-carveout reduction on a headless DGX Spark (never installing third-party OS images such as `spark-os`), recording exact MiB added to `MemTotal` / `MemAvailable`, licence cleanliness, and safe headless behaviour when an HDMI/DP monitor is plugged in (no local graphical output while active; SSH, LAN and serial/recovery boot unaffected).
   - **Second — Optional advisor watermark profile (owner-gated, OQ5):** Soak-test an advisor-only sysctl profile (`vm.min_free_kbytes = 262,144`, `vm.watermark_scale_factor = 50`) under 4 hours of load + page-cache churn with `earlyoom` and the PSI watchdog untouched; expose it in `ragon-admin host setup` **only after explicit owner approval** (**OQ5** default: keep stock `1,048,576` / `200` until the owner approves the smaller reserve).
   - **Third — 64K-page kernel comparison and outside-kernel `mem=` boundary (OQ6):** Document measured MiB vs maintenance/driver trade-off between `6.8-nvidia-64k` and a `7.0` 64K kernel build with tested rollback, and keep GPU DMA / IOMMU isolation **on** in all shipped configurations (**OQ6** default: no shipped feature disables GPU IOMMU/DMA isolation; a one-hour single-box trial boot runs only on explicit owner re-confirmation if earlier steps fall short).
   - **Token translation:** Express every reclaimed GiB in concrete advisor capacity—additional KV context tokens, larger resident/prefill buffers (`#5113`, `#5117`), or unlocked `16-bit + 3 drafts` margin.
2. **Consent and one-command rollback in `ragon-admin host setup`:**
   - Offer advisor host reclaim explicitly on DGX Spark advisor boxes (`ragon-admin host setup --advisor-memory` and `--undo-advisor-memory`; plain `ragon-admin host setup [--yes]` on a normal coding node **never** applies advisor-only reclaim).
   - Print every file, boot parameter or sysctl to be changed, the MiB/token gain, and any trade-off (such as headless-only display), require explicit confirmation, record exact prior state in `HostSetupStore` (`dreamference/vllm_server/host_setup_store.py`), and restore byte-for-byte on `--undo-advisor-memory` (and offer/restore on `ragon-admin advisor remove`).
3. **Hard host-safety limits:** `check_host_safety()`, `earlyoom` (`EARLYOOM_ARGS`) and `MemoryPressureWatchdog` (or the supervisor's pressure watch under `specs/DREAMFERENCE_RAGON_SERVICE.md` S11.10–S11.13) remain active and unmodified at all times.

### 19.3 What a user sees, defaults and limits

- **Normal coding node:** `ragon-admin host check` and `ragon-admin host setup` are completely unchanged (`1 GiB` `min_free_kbytes`, `watermark_scale_factor = 200`, display carveout untouched).
- **DGX Spark advisor box:** `ragon-admin host check` lists optional advisor memory-reclaim status and MiB/token gain; `ragon-admin host setup --advisor-memory` asks once before applying and prints `To undo: ragon-admin host setup --undo-advisor-memory`.
- **Defaults and limits:** Off by default; zero third-party OS images; IOMMU/DMA isolation always **on** in shipped builds; `earlyoom` and PSI watchdog never weakened; `min_free_kbytes` never below `262,144` even when owner-approved (**OQ5** default keeps `1,048,576` until owner sign-off).

### 19.4 What happens when a part fails

| Failure | Behaviour |
|---|---|
| User answers `no` or shell is non-interactive without explicit `--advisor-memory --yes` | Prints `"Nothing was changed."`; advisor runs with standard host settings |
| Existing `/etc/sysctl.d/` drop-in or boot config was written by another tool/admin | Refuses (`"existing drop-in is managed independently"`); overwrites nothing |
| SSH/pipe drops mid-apply or mid-undo | `SIGHUP`/broken-pipe protection in `HostSafetySetup` finishes or rolls back atomically; `--undo-advisor-memory` is idempotent |
| Monitor attached while headless display-carveout reclaim is active | Box boots and serves normally over LAN/SSH with local HDMI output off; `--undo-advisor-memory` + reboot restores display |

### 19.5 Numbered tests to write first

- **ADV19.1.** Coding-node isolation test verifies `ragon-admin host check` and `ragon-admin host setup [--yes]` on a non-advisor machine never propose or write advisor-only carveout or reduced-watermark targets and preserve `min_free_kbytes = 1,048,576` and `watermark_scale_factor = 200`.
- **ADV19.2.** Consent & independent-config test verifies `--advisor-memory` prints exact paths, MiB/token gain, trade-offs and the undo command, writes nothing on `no` or non-interactive stdin without `--yes`, and refuses when an external drop-in/boot setting is already present.
- **ADV19.3.** Byte-exact undo test (`HostSetupStore`, `HostSetupSysctl`) verifies applying `--advisor-memory` and running `--undo-advisor-memory` restores exact prior kernel/boot values, deletes only Ragon's own drop-in/config entry, and succeeds idempotently on repeat runs.
- **ADV19.4.** Safety-invariant test verifies no `host setup` profile can disable `earlyoom`, loosen PSI watchdog thresholds, disable GPU IOMMU/DMA isolation, or set `min_free_kbytes` below the permitted constant.
- **ADV19.5.** `advisor remove` lifecycle test verifies `ragon-admin advisor remove` on a box with recorded advisor memory reclaim restores standard node host settings (or prints the exact undo command when root is unavailable) before restarting the coding model server.
- **ADV19.6.** Trial & token-accounting docs test verifies `docs/dev/advisor.md` states measured MiB reclaimed, equivalent KV/chunk tokens, clean-room provenance, and rollback proof for each tested reclaim mechanism.

---

## 20. Automatic two-box parallel advisor mode on cabled DGX Sparks (#5117, beyond SERVICE §13.8)

**Scope:** Tracker `#5117` (*Spark advisor: add automatic two-box parallel mode over the direct RDMA link*), **only for what `specs/DREAMFERENCE_RAGON_SERVICE.md` (`r13/spec-ragon-service` at `d7cd7628c2`, §13.8, `#5453`, step E11) does not already specify.**

**Already specified in `specs/DREAMFERENCE_RAGON_SERVICE.md` §13.8 (`S13.60`–`S13.65`) and not repeated here:** negotiating RDMA (UCX on GB10 once confirmed) over the paired-key TLS control link with no extra listening socket (`S13.60`); direct-cable-only enforcement without a switch (`S13.61`); the setup/status disclosure `"Direct cable: fast, not encrypted."` (`S13.62`); per-epoch host-memory link-buffer registration without GPUDirect (`S13.63`); non-root service access to RDMA devices with bounded locked memory (`S13.64`); and mid-answer failure plus automatic fallback over TLS to the sequential advisor with the reason in `status` when the cable is missing, slow or pulled (`S13.65`). `#5117` consumes `#5453`'s transport and builds no second RDMA layer.

### 20.1 What exists today

- `PAIR` (`dreamference/advisor/stage_layout.py:64-73`, `ragon-glm53-pair`) runs two DGX Sparks in **sequential (pipeline) mode only**: half 0 computes layers `0–23` (`127.0.0.1:8730` and cluster port `18930`) and hands activations over TCP ports `7611–7614` (`dreamference/advisor/pair_settings.py:1-80`) to half 1 (`24–44`, plus draft layer `45` when `advisor_drafts` is on).
- Neither `AdvisorEnv` (`dreamference/advisor/env.py:21-56`) nor `AdvisorState` (`dreamference/advisor/state.py`) has a parallel-vs-sequential compute-mode setting, start-time capability bar for choosing parallel compute over sequential compute, coordinated two-box layout transition on fallback, or privileged host-setup consent prompt for RDMA device/memlock grants.

### 20.2 What is built (above `SERVICE` §13.8)

1. **Two-box parallel execution in `ragon-glm53-pair` (DGX Spark only, 2 boxes):**
   - Both paired DGX Sparks execute every layer (`0–44`, and draft layer `45` when drafts are on) concurrently—sharding layer compute/experts across the two boxes and exchanging per-layer collective reductions over `#5453`'s direct-cable RDMA link (`specs/DREAMFERENCE_RAGON_SERVICE.md` §13.8).
   - Box 0 remains the sole HTTP/cluster entry (`127.0.0.1:8730` and `18930` / primary `/ragon/v1/advisor/v1/...`), so session hooks (`ragon advise`), queue priority and primary pooling (`advisor_pool.py`) are unchanged.
   - Clean-room evaluation of MIT-licensed ideas from `kindlingai/tessera` is documented in two separate columns—applicable to sequential mode (`#5113`) vs parallel mode (`#5117`)—implemented in our own engine with licence notices per `specs/DREAMFERENCE_RAGON_OPEN_SOURCE.md`.
2. **Parallel-vs-sequential mode selection and forced-sequential switch (`[advisor] spark_mode`):**
   - Having an RDMA link up does **not** by itself dictate compute mode: add `[advisor] spark_mode = "auto" | "sequential"` in `~/.config/dreamference/config.toml` and `--mode {auto,sequential}` on `ragon-admin advisor setup` (persisted in `state.json`; default `"auto"`, **OQ7**, §21).
   - When `spark_mode = "sequential"`, both boxes load and run the 0.9.12 sequential split (`0–23` / `24–44`), even when a healthy direct QSFP cable is connected (providing an immediate operator override and an exact same-hardware A/B baseline).
   - When `spark_mode = "auto"` (default), **setup and every stage start** run a bounded (`<= 10 s`, never during an active answer, `SERVICE` S13.34) capability measurement over the verified direct-cable RDMA link before choosing weight layout:

| Condition checked at setup and every start | Result when all pass | Result when any fails |
|---|---|---|
| Platform is a 2-box DGX Spark (GB10) pair with matching engine build, manifest, drafts and weight precision; direct-cable RDMA (`SERVICE` S13.60–S13.61) meets `>= MIN_PARALLEL_GBIT_S` (`25 Gbit/s` provisional, **OQ8**) and small-message RTT `<= MAX_PARALLEL_RTT_US` (`50 us` provisional, **OQ8**); both boxes pass memory admission including bounded RDMA pinned buffers (`SERVICE` S13.63–S13.64) | Both boxes agree over the TLS control link and load **`parallel`** weight layout | Both boxes agree over the TLS control link, load **`sequential`** (`0–23` / `24–44`) layout over TLS, and record the exact reason in `status` |

3. **Privileged setup consent (and graceful fallback on decline):**
   - Granting the non-root service/advisor account access to RoCE/RDMA character devices (`/dev/infiniband/*`), bounded `LimitMEMLOCK`, and direct QSFP link configuration (`SERVICE` S13.64) modifies host configuration outside `$HOME`.
   - Before running any `sudo` command for RDMA access, `ragon-admin advisor setup` prints the exact commands/files and `"Direct cable: fast, not encrypted."` (`SERVICE` S13.62) and **asks once for administrator consent** (unless `--yes` was explicitly given). If the user declines (or non-interactive `sudo -n` is unavailable), setup **does not fail**: it skips privileged RDMA configuration, completes setup in **`sequential`** mode over encrypted TLS, and states `"Mode: sequential (direct-cable permissions not enabled)"` in `status`. `ragon-admin advisor remove` removes the RDMA grant cleanly.
4. **Coordinated layout fallback and benchmark-law acceptance:**
   - When a cable pull or RDMA fault occurs mid-answer (`SERVICE` S13.65), the running consult fails open, and **both** boxes coordinate over the TLS control channel to transition from the two-box parallel shard layout to the sequential `0–23` / `24–44` layout over TLS so subsequent consults succeed without manual re-setup.
   - Under §0.4 (owner rulings 2026-12-27 / 2026-12-28), non-identical floating-point reduction order in parallel mode is allowed: measure RDMA bandwidth/RTT, compare prefill (reading) and decode (writing) speeds across prompt sizes against `spark_mode = "sequential"` on the same cabled pair, run the **advisor-on benchmarks** (SWE-bench Verified and Ask set), and present the speed table to the owner (no pre-set tok/s gate before first measurements, **OQ8**). Document supported QSFP/ConnectX ports, direct cable rules, setup and `status` verification in `docs/terminal/advisor.md` and `docs/dev/advisor.md`.

### 20.3 What a user sees, defaults and limits

- **`ragon-admin advisor status` on a Spark pair:** shows `Mode: parallel (direct cable, <Gbit/s>, <us> RTT)` plus `"Direct cable: fast, not encrypted."`, or `Mode: sequential (forced by spark_mode=sequential)` / `Mode: sequential (fallback: <reason>)`.
- **Defaults and limits:** `spark_mode = "auto"` on a 2-box DGX Spark pair; sequential-only on macOS, Windows, single-node setups and >2 machines (`> 2` boxes out of scope in 0.9.13); start-time capability probe `<= 10 s`; zero root execution for the running stage.

### 20.4 What happens when a part fails

| Failure | Behaviour |
|---|---|
| Administrator declines privileged RDMA setup prompt | Setup changes no privileged RDMA file, finishes in `sequential` mode over TLS, and records reason in `status` |
| Direct cable absent, routed via switch, or fails `MIN_PARALLEL_GBIT_S` / `MAX_PARALLEL_RTT_US` at start | Pair coordinates over TLS, loads `sequential` mode, and reports measured speed/RTT vs threshold in `status` |
| Cable pulled or RDMA error mid-consult | Active consult fails open; both boxes coordinate teardown and reload in `sequential` mode over TLS with `"fallback: direct cable lost"` in `status` |
| One box configured `spark_mode = "sequential"` and peer `"auto"` | Control handshake selects `sequential` for both boxes (lowest common mode) and states which box forced sequential in `status` |

### 20.5 Numbered tests to write first

*(Complementing `specs/DREAMFERENCE_RAGON_SERVICE.md` §13.8 tests `S13.60`–`S13.65`.)*

- **ADV20.1.** Automatic mode-selection test verifies `spark_mode = "auto"` selects `parallel` only when both peers are GB10 Sparks and the direct-cable RDMA probe passes goodput, RTT and pinned-buffer memory checks, and selects `sequential` with a named reason when any check fails.
- **ADV20.2.** Forced-sequential override test verifies `spark_mode = "sequential"` (and `setup --mode sequential`, or a mixed `auto`/`sequential` pair) runs sequential `0–23` / `24–44` execution even when a passing direct RDMA cable is present, reporting `"forced"` in `status`.
- **ADV20.3.** Start-time capability re-probe test verifies every stage start re-measures RDMA goodput and RTT before loading parallel shards, falls back to `sequential` when link quality regresses below floor, and never runs a probe while an answer is in flight.
- **ADV20.4.** Privileged-consent & decline test verifies `advisor setup` displays the exact privileged RDMA device/memlock steps and `"Direct cable: fast, not encrypted."` before asking, executes no privileged command on `no`, and completes setup in `sequential` mode over TLS.
- **ADV20.5.** Coordinated layout-fallback test (extending `SERVICE` S13.65) verifies a simulated cable pull during a `parallel` answer fails the in-flight consult cleanly and transitions **both** halves together into sequential `0–23` / `24–44` serving over TLS so the next consult succeeds automatically.
- **ADV20.6.** Platform-scope guard test verifies macOS, Windows and 3-stage layouts keep sequential execution and report that parallel RDMA mode is DGX Spark pair only.
- **ADV20.7.** Cabled Spark pair run & benchmark comparison (`runs/5117.sh`) proves parallel consults end-to-end through `ragon advise`, records RDMA bandwidth/RTT and reading/writing speed tables against `spark_mode = "sequential"` on the same pair, proves live cable-pull recovery, and records the advisor-on benchmark result (`RUN-RESULT issue=5117`).

---

## 21. Open owner questions for 0.9.13 (written with defaults above)

Each section above is written so engineering and testing can proceed immediately with the stated default; the owner may confirm or override any row.

| ID | Issue & section | Question for the owner | Default written into this spec |
|---|---|---|---|
| **OQ1** | `#248`, `#75` (§13.2) | Once the 200-pair Spark run finishes, is passing the 200-pair easy-question comparison enough by itself to flip `[features] advisor_effort_rule = true` by default in 0.9.13, or must an advisor-on benchmark slice also confirm no benchmark drop under §0.4? | **Keep `advisor_effort_rule = false` and `advisor_short_context = false` by default** until the 200-pair comparison shows no loss **and** an advisor-on benchmark check (or explicit owner ruling on the 200-pair + truncation report) confirms benchmarks are unaffected. |
| **OQ2** | `#92` (§15.2) | Which three of the four 64 GB M5 Pro Mac minis are assigned to the three-Mac advisor runs, and should cabling stay a 2-cable Thunderbolt chain or add a 3rd cable for a ring? | **Three designated 64 GB Mac minis in a 2-cable Thunderbolt chain** (`stage 0 <-> stage 1 <-> stage 2`, relayed reply `2 -> 1 -> 0` over macOS's standard TCP/TLS bridge, night runs while shared), leaving the fourth Mac mini in the regular Mac node lanes. |
| **OQ3** | `#92` (§15.2) | On stage 0 of the 64 GB Mac chain, keep the `26.8 GiB` NVFP4 n-gram table in an unwired local NVMe file read through bounded (`<= 2 GiB`) mapped windows (`39 GiB` peak), or require a smaller/resident table variant? | **Unwired local NVMe file with `<= 2 GiB` bounded mapped gather windows** on stage 0, keeping stage 0 under `39 GiB` peak with `>= 16 GiB` free host memory below macOS's `48 GiB` wired limit. |
| **OQ4** | `#94`, `#209` (§17.2, §18.2) | Because pure I8 conversion (`84.83 GiB` front) exceeds the `84 GiB` usable GPU ceiling on 128 GB Windows AMD (`96 GiB` dedicated minus `12 GiB` reserve), confirm block-scaled 4-bit (NVFP4) storage for `self_attn.*.weight` and `mlp.shared_experts.*.weight` alongside I8 for the other converted matrices (`83.67 / 83.15 GiB`), gated by `#209`? | **Permitted in `ragon-advisor-nvfp4-i8-v2`** (matching `WindowsPairStorage` today), kept **opt-in** until the exact pack digest passes both the 120-answer gate and the 600-question paired quality night (`#209`). |
| **OQ5** | `#5124` (§19.2) | May `ragon-admin host setup --advisor-memory` offer lowering a dedicated Spark advisor box's kernel reserve (`vm.min_free_kbytes` `1,048,576 -> 262,144`, `vm.watermark_scale_factor` `200 -> 50`, freeing `~4–6 GiB` while keeping `earlyoom` and PSI watchdog on)? | **Not offered in `host setup` until the owner explicitly approves the smaller host-safety margin** after headless display-carveout reclaim is tried first and a 4-hour soak receipt is presented. |
| **OQ6** | `#5124` (§19.2) | May GPU DMA / IOMMU isolation be switched off on one fleet DGX Spark for a 1-hour trial boot of `mem=40G` outside-the-kernel weights, and is DMA-isolation-off acceptable for a shipped product feature? | **Never disable GPU DMA / IOMMU isolation in the shipped product**; run the 1-hour single-box trial boot only if the owner re-confirms a window after display-carveout and watermark findings are read. |
| **OQ7** | `#5117` (§20.2) | Confirm `[advisor] spark_mode = "auto" | "sequential"` (and `ragon-admin advisor setup --mode {auto,sequential}`) as the setting that selects automatic parallel-on-RDMA vs forced sequential on a DGX Spark pair? | **`[advisor] spark_mode` (`"auto"` default, `"sequential"` override)** plus `ragon-admin advisor setup --mode {auto,sequential}`, persisted in `state.json`. |
| **OQ8** | `#5117` (§20.2) | What RDMA capability floor makes `spark_mode = "auto"` pick `parallel` over `sequential`, and what end-to-end speed gain bar applies to `#5117`? | **No pre-set end-to-end speed bar** (owner sets the speed bar after reading the parallel-vs-sequential reading/writing table and advisor-on benchmarks); provisional auto-selection floors `MIN_PARALLEL_GBIT_S = 25` and `MAX_PARALLEL_RTT_US = 50`, calibrated in step E11 / `#5117` so `auto` picks `parallel` only when collective latency beats sequential hand-over. |
