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
| 2026-12-27 / 2026-12-28 | **Owner's law — benchmarks decide:** the advisor is judged by its effect on the **benchmarks** (SWE-bench Verified and the Ask set, advisor on, same build and box class, before against after), never by whether answers are identical token for token. A speed-up or parallel reduction that leaves the benchmarks unaffected within normal run-to-run spread passes; one that lowers them does not ship, however close its intermediate tensors look. Token-equality checks (such as the 120-answer split gate when weights and arithmetic are unchanged) verify stage plumbing and act as quick pre-screens only; they gate nothing by themselves on answer-changing optimizations. Applied to the 0.9.13 comparisons and previews in §13, §15, §17 and §20 by the 2026-12-28 ruling, and standing law for all advisor changes from 0.9.14 on. | §13, §15, §17, §20 |
| 2026-12-21 / 2026-12-29 / 2026-12-30 | **Three Macs (a Studio and two 64 GB minis) and two Windows AMD PCs (2 × 128 GB) ship as experimental in 0.9.13:** off by default, turned on and off by one explicit command whose output says `"experimental"`, no speed claim on the site, release never waits if the three-part floor is missed. Three-Mac stages run under the unprivileged service account without any root relay (`specs/DREAMFERENCE_RAGON_SERVICE.md` §13.1–§13.6, #5437). | §14, §15, §16, §17 |
| 2026-12-22 | **Compact Windows weight pack stays opt-in until proven:** storing converted Windows weights in a compact mixed pack becomes the default only after `scripts/advisor_quality/RULE.md` (#209) says PASS for the pinned pack and program. | §17, §18 |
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

`[features] advisor_mac_chain` (off by default) spreads one model over three paired Macs, one stage each. The rules of the pair hold for it: the keys of the pairing, one answer at a time, a healthy advisor only while every stage is. A session that gets no answer goes on and says so in one sentence. Speed and memory are measured later; the switch is off by default. For 0.9.13's experimental opt-in command and floor (#5371), 3 × 64 GB hardware/layer placement (#92), and the 2 × 128 GB Windows AMD experimental pair (#5372, #94, #209), see §14–§18 below and `specs/DREAMFERENCE_RAGON_SERVICE.md` §13.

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

**Goal:** finish the two comparisons that the night of 2026-12-27 left open, and decide the two defaults on evidence. SERVICE in §13 to §21 means `specs/DREAMFERENCE_RAGON_SERVICE.md` in the draft `3c4f0080ef`.

### 13.1 What exists today

- **Switches,** all off (`ragon-rs/advise/src/hook.rs:130-132`):
  - `[features] advisor_short_context`: only the task, the last steps and the question, in at most 4,096 bytes (`ragon-rs/advise/src/packet.rs:13`).
  - `[features] advisor_effort_rule`: short single lookups at `low`, everything else at `high` (`ragon-rs/advise/src/gate.rs:7-21`). Off: every question at `high`.
  - `[features] advisor_stream`: words as they come; a skip stops both boxes.
- **The accepted Spark kit** has 63 files and the seal `aabe025764728b456737e1dcb06942426d099ce94955097ce7a5dccbf4c997a8`. Its `RULE.md` holds the verdict rule and its `score.py` applies it. It is not in the repository and it is **not** `scripts/advisor_quality/`: that is the kit of #209 (§18).
- **The night of 2026-12-27 with that kit:** short context OPEN with 136 hard pairs, effort rule OPEN with 64 easy pairs, stop with streaming on PASS, stop with streaming off VOID. The kit holds 160 hard and 80 easy questions, too few for NO LOSS in either comparison.

### 13.2 What is built

1. **The first kit stays as it is.** It enters the repository unchanged, under `scripts/advisor_spark/first/` (*default*), with its seal checked by a test. Programs and weights that are too large to commit are named by their hash.
2. **An extension kit with a seal of its own,** `scripts/advisor_spark/more/`: at least 64 new hard and 136 new easy questions, none of them in the first kit. Its rule file is the first kit's, with one addition: which pairs of the first night count. The first kit's scorer leaves out every line of another kit, so this has to be written and reviewed by another model family before the pair is booked.
   - *Default:* a pair of the first night counts when its record passes the first kit's own checks and names the same checkpoint, pair program, answer limit and arm settings as the extension. Each record is checked against the seal of **its own** kit; the questions of the two kits differ by design.
3. **One booking, on a Spark pair,** for the missing pairs of both comparisons. The sealed rule decides on complete, eligible pairs: hard for short context and easy for the effort rule. Easy short-context results are reported separately. Let `b` count pairs where only the baseline is right and `c` pairs where only the candidate is right. The one-sided exact McNemar p-value gives LOSS at p ≤ 0.05, even below 200 pairs. NO LOSS requires p > 0.05, at least 200 pairs, and net loss `(b − c) / pairs` at most 3%. Every other result is OPEN, including a non-significant net loss above 3% at 200 pairs. The scorer reports how many more pairs are needed for OPEN. The engine lead reads both verdicts.
4. **One report on #248,** made by the scorer: both verdicts; for #74 the time to the first word and the total time of both arms; for #75 the right answers and the median wait of both settings; answers cut at the limit, by arm; for #73 the streaming table, the PASS and the VOID, with a link to it.

### 13.3 The defaults

- Both switches stay off until two things exist: the kit's NO LOSS verdict, **and** the benchmarks of §0.4 before and after the change, on the same build and boxes, not lower beyond the normal spread. Nothing else moves a default (owner, 2026-12-28). Put the result and decision on #75. Include the two quality scores (right answers by arm) and the two median waits (prefill plus decode by arm), or link directly from #75 to the #248 receipt containing all four numbers.
- A user who sets a switch keeps that choice, whatever the default becomes.

### 13.4 What happens when a part fails

| Failure | Behaviour |
|---|---|
| A question is in both kits, or a file differs from its seal | the kit refuses before the booking |
| The night ends early | the sealed rule scores only the complete eligible pairs and can still give LOSS |
| Checkpoint, program, limit or arm settings differ between the two nights | the scorer does not count the first night's pairs and names the difference |
| A stop without the readings that the rule asks for | VOID in the report, never left out |

### 13.5 Numbered tests to write first

`tests/test_advisor_spark_kits.py`, unless another file is named.

- **ADV13.1.** The first kit matches its seal; the extension has the counts of §13.2 and shares no question id and no normalized question text with the first. One changed byte, one repeated question: refused.
- **ADV13.2.** Two receipts, each valid under its own seal, are pooled. Refused with the difference named: another checkpoint, another program, another limit, other arm settings, a record whose prompt hash is not in its own kit. Run the sealed verdict cases with the remaining pairs tied: 199 pairs with `b=0, c=0` give OPEN and with `b=10, c=0` give LOSS. At 200 pairs use `b=10, c=4` for NO LOSS at exactly 3%, `b=10, c=0` for LOSS, and `b=16, c=9` for OPEN above 3% without significance. A cut-night fixture with the 199-pair LOSS still reports LOSS.
- **ADV13.3.** The report made from fixed rows has every field of §13.2 point 4. The receipt has both #75 scores and both median waits. The #75 result fixture either gives all four values or links directly to that receipt. An answer cut at the limit counts as the rule says, also when a verdict stands before the cut; moving an easy short-context row into the judged set turns the test red.
- **ADV13.4.** Stop telemetry of both boxes, once with and once without the busy readings, gives PASS and VOID in the report. A report without the VOID row is red.
- **ADV13.5.** `ragon-rs/advise/tests/hooks.rs`: with the rule off every question is sent at `high`; with it on, short single lookups at `low` and all others at `high`, read from the request that the stub server received.
- **ADV13.6.** Same file: a hook that starts with no settings file, and one with a file that names neither switch, send the full packet at `high`. The test reads the request, not the fields of `Env`.

**Open points:** the benchmark slice and the size of the normal spread. The engine lead measures them from repeat runs and brings the cost to the owner. They block the defaults and nothing else.

---

## 14. Experimental three-Mac advisor opt-in command, off-by-default isolation and release floor (#5371)

**Goal:** one command turns the experimental advisor on three Macs on, one turns it off, and who does neither notices nothing. The stage itself is SERVICE §13.1 to §13.6 (#5437).

### 14.1 What exists today

- The switch `[features] advisor_mac_chain`, off (`dreamference/cli/advisor_command.py:80-82`). While it is off, `setup` does not know `--machines` and answers with the usage line and exit 2 (`:186-203`, `:233-238`), and a recorded chain is ignored by the launcher (`ragon-rs/src/advise.rs:159-165`).
- A user has to edit the settings file by hand (`docs/terminal/advisor-three-macs.md:13-18`). A command is written on a branch at `174be24025` and not landed.

### 14.2 What is built

1. **`ragon-admin advisor experimental {on,off}`,** one command for the Macs and for Windows (§16). On a Mac it writes `advisor_mac_chain`.
   - It writes the user's own settings file (`ConfigPathResolver.user_path`) and no other. Comments, other keys and the file's mode stay. `off` gives the file back as it was before `on`.
   - It holds a lock from reading to replacing, so two commands at once both take effect.
   - *Default:* when another file is in force here (`--config`, `DREAMFERENCE_CONFIG_PATH`, or a `dreamference.toml` or `.json` of the folder; `ConfigPathResolver.resolve_path`), it changes nothing, names that file and ends with 1, because the switch would have no effect.
2. **Words:** the command and both docs pages say "experimental" and name `on` and `off`. No page and no message claims a speed.
3. **The floor.** All three, or #5371 stays out and the release goes on:
   - an installed package sets the stage up and removes it as SERVICE E2 and E3 demand, without a relay;
   - ADV14.5 is green on the installed package;
   - one installed run with the real weights answers on three Macs (§15).

### 14.3 What a user sees

- `on`: one warning with the word "experimental", the settings file and the command that turns it off; exit 0. A second `on` or `off` says that nothing was changed; exit 0.

### 14.4 What happens when a part fails

| Case | Behaviour; in each nothing is changed and the exit code is 1 |
|---|---|
| Linux | says that the experimental advisors are for three Macs and for two Windows PCs |
| `off` while a stage is set up here | names `ragon-admin advisor remove` |
| The settings file is there and is no valid TOML, or cannot be read | names the file and the fault. A file that is **missing** is no fault: `on` makes it |
| The write is cut off | the old file is whole; a leftover copy is swept by the next command |

### 14.5 Numbered tests to write first

- **ADV14.1.** `tests/test_advisor_command.py`: without a settings file, `advisor setup --machines a b c` prints the usage and ends with 2, makes no file and asks no machine.
- **ADV14.2.** Same file: `on` then `off` through the command line gives the first bytes and the first mode back, with comments and sibling keys in the file; `on` prints "experimental" and the `off` command.
- **ADV14.3.** Same file: each row of §14.4 and the case of another file in force: exit 1, and the bytes of every settings file are the same. A missing file is made by `on`.
- **ADV14.4.** `tests/test_feature_switch_file.py`: two processes turn two different switches of one file at the same moment, and both are on afterwards. A fault put in before the replacement leaves the old bytes and no copy after the next command.
- **ADV14.5.** The off state, on the installed package. A home holds the record of a set-up chain and the switch is off. After a session start, `ragon advise --status` and the node's start: no advisor hook in `config.toml` or `hooks.json` of `$CODEX_HOME`; no advisor-only listener on 7611 or 8730 and no advisor dispatch registered for the requests in `ragon-rs/vectors/advisor/node-requests.json`. Inspect the node's actual dispatch registration so a registered handler that refuses every request fails the test. From SERVICE E10 on, inspect advisor dispatch on the shared door and verify that the door continues to serve ordinary node traffic; no launchd job and no new file. In a second home without any record, the output and exit code of `ragon-admin advisor status`, `ragon-admin node status` and `ragon advise --status` equal the texts recorded in the repository. **Control:** start the same installed build and fixture with the switch on. The same registration checks find both the hook and advisor dispatch.
- **ADV14.6.** The docs page says "experimental", names `on` and `off` and has no speed. `runs/5371.sh` is run against stand-ins and has to end with 1 and `result=FAIL` when the stage program is not the installed and pinned one, when the stage's manifest is not the pinned one, when no answer comes, and when `remove` leaves a job, key, listener or file (SERVICE E3).

---

## 15. Three-Mac advisor preview hardware, 48-layer Flash-Next split, memory admission and 120-answer pre-screen (#92)

**Goal:** the installed advisor answers on a Mac Studio and two 64 GB Mac minis with the real weights. **Switch:** `advisor_mac_chain` (§14), off; the off state is tested by ADV14.1 and ADV14.5.

### 15.1 What exists today

- `MAC_CHAIN` (`dreamference/advisor/stage_layout.py:75-84`): program `ragon-mac-stage`, layers `0-15`, `16-31`, `32-47`, `local-inference-lab/Qwen3.8-Flash-Next-NVFP4` at revision `c7905098299b9db92f4fa6814759be6e609632f7` with its manifest digest.
- The gate `scripts/advisor_answer_gate.py`, and one reference of 120 answers, made by one 128 GB Mac that ran all three stages. On 2026-12-28 three 64 GB Macs over 2.5 Gbit Ethernet gave the same 120 answers. That run used the engine's programs directly. **No installed setup has answered yet.**
- `.github/release-engine-macos.json` names `ragon-serve` only.

### 15.2 What is built

1. **Proof fleet (owner, 2026-12-28):** one Mac Studio and two 64 GB M5 Pro minis over two Thunderbolt cables in a chain. Setup measures the available ways and fixes the fastest passing way to each neighbour. At each start it remeasures the fixed way and measures alternatives only when that way fails or falls below its floor (300 Mbit/s or half its setup speed). A fallback is for that run (SERVICE S13.30 to S13.35). Answers and control go back 2, 1, 0; no connection joins the first and the last Mac.
2. **Placement:**

| Stage | Holds |
|---|---|
| 0 | embeddings, the n-gram table read from its file on the local disk, layers 0 to 15 with the table's injection at layer 1 |
| 1 | layers 16 to 31 |
| 2 | layers 32 to 47, `hyper_connection_mixer`, norm, head |

3. **Admission:** one session, at most 65,536 tokens of context, pieces of at most 512 tokens, no drafts. A stage starts only when its planned peak fits the device's reported working set, the wired limit and the available memory less 16 GiB. It reads `kern.memorystatus_level` before and during the load and while it answers. A pressure reading or no reading: exit 75 (`tests/data/mac_stage_options.json`).
4. **The package** carries `ragon-mac-stage`, signed, with its hash in the release file.
5. **The split pre-screen.** After installed setup, compare the 120 answers with the single-Mac reference using `scripts/advisor_answer_gate.py`. *Default:* flag more than 5% of answers with any changed token for diagnosis. The proof script derives the flag from the complete comparison's mismatch count and records the comparator's output separately from benchmark verdicts. Answer sameness is a quick pre-screen with no acceptance gate. The advisor-on SWE-bench Verified and Ask benchmarks in §0.4 decide. Report speed and peak memory without a speed floor.

### 15.3 The pin and the reference

- **The pin is the revision in `MAC_CHAIN`.** The feasibility note read the shapes of another revision, `6c01ac378d22`. Its memory plan (39, 37 and 37 GiB, table windows of 2 GiB) is a design estimate and no proven fit of the pin.
- Record the reference on one 128 GB Mac with `scripts/advisor_stage_answers.py --program <pinned-stage-binary> --ckpt <stage-0> <stage-1> <stage-2> --prompts <pinned-prompts> --out <reference>`. The fixture identity is the `MAC_CHAIN` pack revision and all three shard digests in `.record.json`, plus the exact engine revision and stage binary SHA-256 from the installed candidate's release receipt. Keep both receipts with the fixture. Regenerate the single-Mac reference when the pack, program or prompt set changes.

### 15.4 What happens when a part fails

| Failure | Behaviour |
|---|---|
| Too little memory, or pressure | exit 75, no weights loaded; setup puts the Mac back (SERVICE S13.23) and names what is missing |
| `generation_config.json` missing, or a shard with another hash | setup or the gate refuses and names the file |
| A stage or link is lost | the running answer fails and the session goes on without advice; the other stages keep their weights and join again (SERVICE S13.13, S13.15) |

### 15.5 Numbered tests to write first

- **ADV15.1.** `tests/test_advisor_pair.py`: from the pinned file list, each stage gets exactly the shards that hold its tensors, `generation_config.json` goes to all three, and a list of another revision is refused by its digest.
- **ADV15.2.** Engine, with stand-in device readings: the largest plan that fits is admitted and one byte more is refused, for each of the three limits; so are a second session, 65,537 tokens and a piece of 513. Pressure that comes during the load and pressure during an answer both end in 75. The allocator's own count, table windows included, never passes the plan.
- **ADV15.3.** Engine: stage by stage, prefill and decode against recorded fixtures: four **different** residual streams, the table's injection with its token history, sparse attention above its selection limit, mixer and logits. Record fixtures from §15.3's pinned pack and engine. Check shapes, stream order and decode against prefill. Record relative L2 error for each nonzero reference row and absolute L2 error for zero rows so the engine lead can localize mismatches.
- **ADV15.4.** `tests/test_ragon_service_mac_stage.py`: the connections seen during an answer are 0-1 and 1-2 only, no process runs as root, and after the loss of stage 1, and then of stage 2, the running question fails and the next one is answered.
- **ADV15.5.** `tests/test_advisor_answer_gate.py`: 120 equal answers give a clean diagnostic. One changed token identifies its answer, six changed answers stay within the default, and seven flag the pre-screen. The proof checks the engine revision and binary hash against the release receipt before comparing. Missing or mismatched provenance, prompts, stop sets or shards are refused as invalid comparisons. A cut recording resumes. Neither answer-count outcome sets the benchmark verdict.
- **ADV15.6.** The release check takes the program out of the package and compares its hash with the release file. A package without it, or with another one, is red.
- **ADV15.7.** `runs/92.sh`, on the §15.2 proof fleet: installs, sets up with SERVICE E2's three commands, restarts the Macs with nobody signed in, gets an answer through an installed client, records the pre-screen and the benchmark receipts, removes, and finds nothing left (SERVICE E3).

**Open points**

| Point | Who | What it blocks |
|---|---|---|
| Peak of each stage on the pinned revision, table windows included | engine lead, on one 64 GB Mac per stage | the caps in ADV15.2, the installed run |

---

## 16. Experimental Windows advisor pair opt-in, peer discovery, link probe, uninstall cleanup and release floor (#5372)

**Goal:** the installed pair of Windows PCs is turned on by one command, finds its peer, answers and leaves nothing behind.

### 16.1 What exists today

- `[features] advisor_windows_pair`, off (`dreamference/cli/advisor_command.py:85-87`), with setup, stage service, status and removal behind it. The installed pair has not answered yet.
- What stood in the way:
  1. The command of §14 is not landed.
  2. `dreamference/node/node_browser.py:183-222` finds nodes only with `avahi-browse`, which Windows does not have. The shared resolver above it already repeats a miss for one minute (`dreamference/node/node_pairing.py:437-490`); it repeats a browse that can never succeed there.
  3. `dreamference/advisor/ssh_link_probe.py:51-56` counts the login as transfer, so a 1 Gbit/s link measures below the limit of 300 Mbit/s.
  4. `ragon node pair` sets `BatchMode` and `ConnectTimeout` (`dreamference/node/node_pairing.py:363-371`) and still has no limit for the whole command.
  5. `install.ps1:1639-1705` removes the service, its firewall rule and its folder only when the service is still registered and starts Ragon's program. After a half-made setup the pair's records, locks, known hosts, folder rights and service profile stay (#5402). A reinstall over kept data fails when the node was never healthy (#5004).
  6. `.github/release-engine-windows.json` at this head names an engine without `ragon-advisor-packed.exe`; the release line has a later engine, still without #4914 and #5313.

### 16.2 What is built

1. **The command of §14** writes `advisor_windows_pair` on Windows, with the same rules. `off` is refused while a stage or an offer is there.
2. **Finding the peer:** on Windows the browse asks the system's own resolver, for IPv4 and IPv6, so that an overlay name with an IPv6 address alone works. The one-minute retry of the shared resolver stays as it is, with its rule never to use a remembered address. "Not on the network" is said only after it; a refusal keeps its own words.
3. **The link probe** starts its clock at the first byte of the payload. The limit of 120 s for the whole probe stays. SERVICE §13.7 replaces the probe when it replaces ssh.
4. **`ragon node pair` ends after 60 s** when no person can answer it (*default*), ends its child and takes back the key line it had staged.
5. **Uninstall** goes by what is there, not by whether the service is registered: service, firewall rule, `%SystemRoot%\RagonAdvisor`, the service account's profile, the two access lines on the model folders, pair records, `~/.ssh/.ragon-advisor.lock`, `link.lock`, `stage.lock` and the pair's known-hosts lines. A service of that name that runs another program is left alone. Reinstall takes over kept data of a node that was never healthy.
6. **The release file** names `ragon-advisor-packed.exe` from an engine with #4914 and #5313.
7. **The floor** is that of §14.2 point 3, on two Windows PCs, and #4967 has reviewed what the switch turns on.

### 16.3 The off state

- An `advisor` command says that the advisor on two Windows PCs is experimental and off, names `ragon-admin advisor experimental on`, and changes nothing. This text replaces "comes in 0.9.13"; no other command's output changes. `status`, `stop` and `remove` still work on an older setup.

### 16.4 What happens when a part fails

| Failure | Behaviour |
|---|---|
| Link below 300 Mbit/s | setup refuses before the download and prints what it measured |
| The peer is not found within the minute | "is not on the network"; nothing is changed |
| `ragon node pair` gets no answer | ends within its limit, exit not 0, no key left |
| The two PCs have other builds or packs | setup refuses and names both |

### 16.5 Numbered tests to write first

- **ADV16.1.** `tests/test_advisor_command.py`: ADV14.2 and ADV14.3 on Windows, and `off` refused once with a stage and once with an offer.
- **ADV16.2.** The off state on the installed package: as ADV14.5, with a recorded pair. No service, firewall rule, folder in `%SystemRoot%`, lock, hook or advisor-only listener. The node's actual registration has no advisor dispatch for `node-requests.json`. From SERVICE E10 on, assert this on the shared door and verify ordinary node traffic still works. Ordinary commands print the recorded texts. **Control:** with the switch on, the same test finds the hook and advisor dispatch on the same installed build.
- **ADV16.3.** `tests/test_advisor_windows_pair.py`, through `advisor setup`: a peer with only an IPv6 address is found; one that is missed for 9 s is found; one that never comes is "not on the network"; one that refuses is reported with its refusal. `avahi-browse` is not started.
- **ADV16.4.** The probe with a stand-in `ssh`: 2 s of silence and then a payload at 1 Gbit/s pass the limit; a slow payload fails it; a part of the payload, none, and one that passes 120 s are errors.
- **ADV16.5.** `ragon-rs/src/node.rs`: `ragon node pair` against a child that never answers ends within the limit, the child is gone, and the staged key line too.
- **ADV16.6.** `install.ps1` tests: from a setup cut after each step, once with the service registered and once without, `-Uninstall` leaves none of the things of §16.2 point 5; another program's `RagonAdvisor` stays; reinstall over kept data of a never-healthy node works.
- **ADV16.7.** The release check takes `ragon-advisor-packed.exe` out of the package, compares its hash, and starts it on Windows as far as its version line. A package without the sidecar archive with `ragon-admin` is red.
- **ADV16.8.** `runs/5372.ps1`: ties the installed program to the head, turns the switch on, sets up the pair itself, requires stage 0 on this PC, asks "What is 17 times 23?" and accepts `391` only as a whole number, removes, and looks for leftovers. Against stand-ins it fails for another build, for no local stage 0, for `1391`, and for one leftover.

---

## 17. Windows two-by-128 GB HIP advisor engine, mixed NVFP4/I8 weight pack and memory admission (#94)

**Goal:** the engine of the Windows pair runs both halves of the packed model within its memory plan. **Switch:** `advisor_windows_pair` (§16), off; the off state is ADV16.2. Order: #205, #5372, then this issue; in the engine #206 and #207 before #208. Windows goes before the Macs when writers are short.

### 17.1 What exists today

- Plan, storage form, packer, download, pins and admission: `dreamference/advisor/windows_pair_{plan,storage,packer,source,pins,box}.py`. The stage service: `ragon-rs/supervisor/src/advisor_stage.rs`.
- On 2026-12-29 the two PCs loaded one half each and answered over the encrypted link, from branches that have not landed (#4914, #5313). The programs were not an installed package. This shows that the engine works, not the product.
- **Half-parity pre-screen:** #205 owns the pinned projection and dense KDA/mHC prefill/decode contract, including bounded uploads and no resident 16-bit expansion. The pinned engine `242c6dde6bea2b5109533d5bc8df8a0d813cb55c` supplies the half-check runner and its reference procedure in `docs/advisor-packed-windows.md`. A passing native #205 receipt for the pinned pack and build is still owed by #205. `runs/4914.ps1 -Step half` does not exist in that engine revision.

### 17.2 What is built

1. **Placement and form,** as pinned today: layers 0 to 23 with the embeddings, and 24 to 44 with norm and head. Routed experts stay in the checkpoint's NVFP4; the matrices that `WindowsPairStorage.four_bit` names are held in 4 bits, the other converted matrices in 8 bits with a scale per row. Vision and draft layers are left out.
2. **Admission,** by `WindowsPairBox.refusal` and again by the engine. All of these, with what other programs hold counted: the dedicated GPU memory leaves 12 GiB and the 64 MiB driver margin beside the plan; host memory leaves 10 GiB, 256 MiB and the rows of a check; the system's **and** the process's commit each leave 10 GiB.
3. **Download and packing,** one checkpoint file at a time: hash, pack this PC's half, compare with the manifest, delete the source. A packed file that was verified stays for the next try and is hashed again before it is used.
4. **Upload and kernels:** the pinned upload window stays inside its declared limit (#4477, #4914); nothing spills into shared GPU memory; the kernels of #5313.
5. **Link:** the wired switch first; it does not limit the pair as measured in #207. Runs on PCs that are shared are at night.
6. **Quality:** §18. It decides about the pack, not about whether the experimental pair may ship; that is the floor of §16.

### 17.3 Limits

One session, 65,536 tokens of context, pieces of 512, no drafts; 96 GiB of dedicated GPU memory set in the firmware; about 100 GB of free disk. Speed and peaks are reported without a floor.

### 17.4 What happens when a part fails

| Failure | Behaviour |
|---|---|
| Any limit of §17.2 point 2 | exit 75 before the load, with what is short and what to do |
| A file with another hash | the setup stops, no service starts, verified files stay |
| The other PC is away for 60 s in setup, or the load takes over 15 min | setup stops the service, keeps the registration and gives the reason (`dreamference/advisor/windows_stage_load.py:10-11`) |
| The link is lost in an answer | the session goes on without advice; the stages join again by themselves |

### 17.5 Numbered tests to write first

- **ADV17.1.** `tests/test_advisor_windows_pair.py`: both halves at the limits of §17.3 are admitted on an empty 96 GiB PC; with every converted matrix in 8 bits the front half is refused.
- **ADV17.2.** `tests/test_advisor_windows_pair_source.py`: packing twice gives the bytes of the manifest; bad scales and reserved names are refused; after a cut only what is missing is done again; a verified file that was damaged since is found and packed again.
- **ADV17.3.** For each limit of §17.2 point 2, one reading that just fits and one that is 1 MiB short, with memory held by another program, with system commit and process commit apart, and with a reading that is missing.
- **ADV17.4.** Engine: over all shard shapes the upload window stays inside its limit and no matrix is held in 16 bits. Each half against the fixtures of the pinned reference: projection, dense and sparse attention (below and above the selection limit), experts, the 23/24 boundary, final logits and pick. #205's reference and comparator define the fixtures and contract. From the engine revision in §17.1, run `./scripts/advisor_packed_half.ps1 -Stage <0-or-1> -Build <build> -Pin <pack-manifest-sha256> -Work <evidence> -Half <half> -Reference <reference> -ReferencePin <reference-sha256>` for each half, after exchanging the two inventory receipts. *Default pre-screen tolerance:* at most 0.015 relative L2 error per token, the pinned runner's base bound. Record the full comparator results and any misses. Half-parity is diagnostic. The advisor-on SWE-bench Verified and Ask benchmarks in §0.4 decide.
- **ADV17.5.** `status` and setup do not call a stage ready from a report that is half written, older than its limit, of another start with the same process number, or of another build, pack or split. A whole and fresh report of this start is ready.
- **ADV17.6.** `ragon-rs/supervisor/tests/advisor_stage_windows.rs`: the link is cut in an answer: the question ends, stage 0 lives, and after stage 1 is back the next question is answered.
- **ADV17.7.** `runs/94.ps1`: installs and sets up through §16, records peaks and speed of both halves with real weights, and requires the receipt of §18's gate for the same pack and program.

---

## 18. Windows compact weight pack quality night, 120-answer gate and default-pack promotion (#209)

**Goal:** the packed weights of the Windows pair become the default pack only after the accepted rule says PASS.

### 18.1 The rule, and what exists

- **The rule is `scripts/advisor_quality/RULE.md`, and `scripts/advisor_quality/verdict.py` applies it.** It has two sets, the gate and the night. This document adds nothing to it and changes nothing in it.
- The kit is accepted and in the repository; its sealed folder has the 600 recorded Spark answers (`MANIFEST` `d8699950d49e4ed1dd7f308502040e96ca37cb9dd03a4892686973b38956a86c`). The Windows runs have not started.
- `scripts/advisor_answer_gate.py` is another gate, for a split with unchanged weights (§15). It is not used here.

### 18.2 When it runs and who reads it

1. **After** #4914 and #5313 are in the pinned engine, #206 has both halves at their bar and #4945 has the chain. **On** the Windows pair, at night.
2. **By `runs/209.sh`,** in the repository before the first run, with the steps `prepare`, `trial`, `gate`, `night`, `collect`, `est_minutes` in its head and the `RUN-RESULT` line at the end. It refuses the night until the gate has passed with the same pack and program. Only PASS of both sets is `result=PASS`; every other word of the rule, OPEN too, is `result=FAIL` with that word in the line before.
3. **The engine lead reads the verdict** and puts it on #209 with the load peaks and the measured speed.
4. A repair that changes the pack or the program needs a new seal and both sets again.

### 18.3 What PASS changes in the product

- **Experimental availability and default pack are two things.** The switch of §16 makes the pair available and stays off by default, before and after PASS. The pinned pack is the only one there is, so whoever turns the switch on gets it, before PASS too.
- **Before PASS,** setup and `status` say "packed weights, quality not proven yet", and so does the docs page.
- **After PASS,** that line goes and the docs name the pack as the default, with the measured speed and peaks. The word "experimental" stays until the owner takes it off.
- **How the product knows** (*default*): `dreamference/advisor/data/windows_pair_quality.json` holds the verdict, the SHA-256 of the pack's manifest and that of the program. It counts only when both equal what this build pins. A change in the packer's source changes neither by itself; ADV17.2 finds a packer that no longer makes the pinned files.

### 18.4 What happens when a part fails

| Failure | Behaviour |
|---|---|
| The seal, a reference or a program does not match | the kit refuses, as its rule says |
| Any verdict but PASS | the pack does not become the default; the result goes to #209 and the engine lead |
| The receipt names another pack or program | the product treats it as no receipt |

### 18.5 Numbered tests to write first

- **ADV18.1.** `tests/test_advisor_quality_run.py`: the sealed set passes the kit's own reader; one changed answer, another program and a missing repeat are refused.
- **ADV18.2.** `tests/test_run_209.py`, with the kit's stand-in pair: the night is refused with no gate, a failed gate, an open gate, and a gate of another pack or program. The script has its head and its last line; an OPEN set gives FAIL there.
- **ADV18.3.** The receipt counts for the pinned manifest and program; one changed byte in the pinned manifest, or another program hash, and it does not.
- **ADV18.4.** `tests/test_advisor_quality_run.py`, on `verdict.py` itself: 60 wins and 78 losses in a whole night: `PASS`. 80 and 99: `NOT CLEAR`. 0 and 18: `FAIL`. One pair short of a whole night: `OPEN`. Answers whose source does not check out: no PASS.
- **ADV18.5.** Through `advisor setup`: switch off, no setup, with and without a receipt; switch on and no receipt, the line "quality not proven yet"; switch on and a matching receipt, no such line; a receipt of another pack, the line again.
- **ADV18.6.** The speeds and peaks on the docs page equal those of the committed receipt; without a receipt the page has none.

---

## 19. Advisor host memory reclaim, display carveout order, consent, rollback and host-safety limits (#5124)

**Goal:** find out whether an advisor box can give the model more memory safely. **Nothing is offered to users yet.** The offer depends on a result that shows it works and on a proven way back.

### 19.1 What exists today

- Before a stage loads, its start gives back what an earlier load left behind (`dreamference/advisor/start_memory.py:54-91`; called at `dreamference/advisor/process_engine.py:338` and `:368`, `dreamference/advisor/stage_generator.py:70`), without root. The gain depends on the state of the box; there is no fixed figure.
- Setup turns the desktop off with the person's consent (`dreamference/advisor/service.py:288-297`). `advisor text-only off` lets it load again at the next restart, and `remove` does so only when the advisor had turned it off.
- The node's reserve: `vm.min_free_kbytes` up to 1 GiB and `vm.watermark_scale_factor` 200 (`dreamference/vllm_server/vllm_server_manager.py:218-223`).
- Measured on 2026-12-28: a smaller kernel reserve gave about 6 GiB a box in a trial of nine minutes, and was put back. With `mem=40G` the page records shrank by 1.36 GiB; that CUDA can use the hidden memory is not shown.

### 19.2 The order of the work

1. **The display carveout first** (owner, 2026-12-28): how it can be made smaller or lent, under which licence, with our own small change. No foreign system image is installed.
2. **Then** the 64K-page kernel: the older line or a build of our own, on one box.
3. **Then** weights outside the kernel's memory. It needs the GPU's DMA isolation off. The owner allowed that for **one** trial boot on one box; the booked hour of 2026-12-28 passed unused. This says nothing about a product: Ragon ships with the isolation on.

The smaller kernel reserve is apart from this order: it lowers a margin of host safety and waits for the owner's word.

### 19.3 The switch and the off state

- There is **no** option for it in `ragon-admin host setup` until a method has its feasibility result, its way back has been shown on a box, and the owner has agreed to what is offered. `host check`, `host setup` and `advisor setup` stay as they are.
- When a method is chosen, this section gets its command, its consent text and its recovery steps before any code (law 1.23). Bound already: it asks before it changes anything, records the state before, undoes with one command, changes no coding node, and leaves `check_host_safety()`, earlyoom and the pressure watchdog as they are.

### 19.4 What a result has to show

For each method, on one box, before it may be offered: available memory before and after, and the same in tokens of context; a load and a long answer under the pressure readings of today; the way back after a normal end, after a cut in the middle and after a restart; for the display, what a screen shows that is plugged in before and after the boot, and how a person gets in without one.

### 19.5 Numbered tests to write first

- **ADV19.1.** `tests/test_host_setup_transaction.py`: on a coding node and on an advisor box, `host check` and `host setup --yes` plan exactly the steps of today and write none of the settings of §19.2.
- **ADV19.2.** Through the command line: `ragon-admin host setup --advisor-memory` is a usage error and writes nothing.
- **ADV19.3.** `tests/test_advisor_command.py`: `advisor remove` lets the desktop load again at the next restart when the advisor turned it off, leaves it off when it was off before, and says so when it cannot.
- **ADV19.4.** With the advisor set up, a load on a box below the safety check is refused, and pressure during a load ends it. Both are observed at the start of the engine, not in a list of settings.
- **ADV19.5.** When putting the desktop back fails, `remove` still ends the stage and starts the model server again, and names the command that is left to do.
- **ADV19.6.** Each result under §19.4 is a receipt with all its fields; a receipt without the way back is refused.

The tests for the apply and undo of a method are written with that method: cut in the middle, a restart in between, a value that somebody else changed meanwhile, and an undo that fails.

**Open points**

| Point | Who | What it blocks |
|---|---|---|
| Whether the carveout can be reclaimed, its licence, the risk with a screen, the way back | research job of #5124 | every offer to users |
| 64K pages: which kernel line; memory before and after | the same, on one box | the second step |
| A new hour for the DMA trial | the owner is asked for the window | the third step |
| Whether an advisor box may keep a smaller kernel reserve, with which values and after how long a trial | the owner, after a measured long run | that setting only |

---

## 20. Automatic two-box parallel advisor mode on cabled DGX Sparks (#5117, beyond SERVICE §13.8)

**Goal:** two DGX Sparks with a direct cable work on every layer together, and fall back to the sequential advisor by themselves. The transport is SERVICE §13.8 (S13.60 to S13.65, #5453, step E11) and is not repeated here; the ports are those of S13.57 before step E10 and of S13.55 from it on. Order: after #5113 and #5453.

### 20.1 What exists today

`PAIR` (`dreamference/advisor/stage_layout.py:64-73`) is sequential: layers 0 to 23 on one box, 24 to 44 on the other. Neither `AdvisorEnv` nor `AdvisorState` knows a mode.

### 20.2 What is built

1. **The parallel mode,** in our own engine, for exactly two DGX Sparks. The first box stays the only one that takes questions.
2. **Who may talk to whom (owner, 2026-12-30):** stages that the primary has paired and keyed exchange model data directly, over the cable too. Everything else reaches a node only through its primary. A pair in no cluster pairs as today.
3. **The switch:** `[advisor] spark_mode = "auto" | "sequential"` and `advisor setup --mode`. Release this feature only after the benchmarks in §20.3 pass. From that release, an unset mode uses `auto`: setup and start choose parallel automatically on a suitable cable under points 4 to 7. A `sequential` override runs both sequential halves and skips parallel downloads, link probes and consent prompts. The settings file is read at every start and wins over what setup recorded. When one box says `sequential`, both are.
4. **The choice.** At setup and at every start, never during an answer, the pair measures the direct link and takes parallel only when all hold: two DGX Sparks; RDMA on a direct cable (S13.61); the measured link reaches the limits below; both boxes admit their parallel part with the locked buffers (S13.63, S13.64); both have both layouts on disk. Otherwise sequential, with the reason in `status`.
   - The measurement (*default*): a fixed 256 MiB payload in each direction, the slower one counts; then 1,000 round trips of 4 KiB, the median counts; all within 10 s, and no result in that time counts as slow.
5. **Both layouts are there before parallel is taken.** Setup fetches and checks each box's sequential half first, by today's pinned manifest, then the parallel part, by a pinned manifest of its own. The disk check counts both. Nothing removes the sequential files while the pair is set up. Without the parallel part, or without room for it, the pair is sequential.
6. **The fall-back.** The cable is lost: the running question fails and the session goes on without advice. The first box stops taking questions, both unload, and both load the sequential half. **The pair takes a question again only when both report the same layout, build, manifest and start of that layout.** Until then hooks get "loading" and go on without advice. It tries parallel again at the next start, not in between.
   - Only a fault of the link or of the parallel mode leads here. Another build or other weights on one box is refused in both modes.
7. **Consent.** Access to the card is one root step at setup (S13.64). Setup shows the commands and the line of S13.62 and asks. A no, or no terminal, gives the sequential advisor and a successful setup. *Default:* no option of the command line counts as this yes. `remove` takes the access back.
8. **Ideas from `kindlingai/tessera`** (MIT) are listed in two columns, for the sequential advisor (#5113) and for the parallel one, and written anew in our engine with the licence note.

### 20.3 How it is accepted

- Reading and writing speed of parallel against `spark_mode = "sequential"` on the same pair, build and day, as a table for the owner. There is no speed bar until the owner has seen it.
- Answers may differ. The benchmarks of §0.4 decide, sequential before and parallel after. Run the candidate with the mode unset and confirm that it selects parallel. Both suites must pass before release.
- *Default slice and spread, from #248 (§13.2):* before either arm runs, seal the first 200 eligible SWE-bench Verified instance IDs in sorted order and 200 Ask trials drawn evenly from the pinned Ask set in case-ID order, with repeat seeds recorded. Pin the suite revisions, scoring, answer limits, arm settings and run order in the receipt. Run the same lists in both arms with the advisor on, on the same build and Spark pair, and score complete paired outcomes per suite. The default acceptable spread is at most 3 percentage points of net loss with one-sided exact McNemar p > 0.05 and at least 200 complete pairs, as in #248. LOSS or OPEN in either suite keeps the feature out of the release.

### 20.4 What happens when a part fails

| Failure | Behaviour |
|---|---|
| No cable, a switch between the boxes, or a slow link | sequential, with what was measured in `status` |
| The cable is pulled in an answer | §20.2 point 6; `status` says "sequential: the direct cable was lost" |
| One box does not come back with the sequential half | the pair is not healthy, names that box and takes no question |
| A Mac, a Windows PC, or more than two boxes | sequential; `--mode` is refused there |

### 20.5 Numbered tests to write first

`tests/test_advisor_spark_mode.py`, with stand-in stages, unless said otherwise.

- **ADV20.1.** An unset mode and explicit `auto` each take parallel when every condition of §20.2 point 4 holds, with the link exactly at the limits; each condition broken alone, on both boxes and on one only, gives sequential and its own reason.
- **ADV20.2.** `sequential` in the settings, by `--mode`, and on one box only while the other says `auto`: both boxes run the sequential halves even on a good cable, also after a restart and after setup has run again. These cases request no parallel file, probe no parallel link and ask no root question.
- **ADV20.3.** Every start measures again; a link that has become slow gives sequential; a measurement without an end counts as slow after 10 s; none is begun while a question is answered.
- **ADV20.4.** Setup shows commands and line before it asks. After a no, and without a terminal, no root command ran and the pair answers over TLS.
- **ADV20.5.** The cable is lost in an answer: that question fails, the next is answered by the sequential halves. While one box is still loading, and when it fails to load, no question reaches either box. With another build, other weights or a damaged sequential file on one box, the pair refuses and does not fall back.
- **ADV20.6.** On a Mac, on Windows and with three stages, the real choice gives sequential and `--mode` is refused.
- **ADV20.7.** `runs/5117.sh`, on the cabled pair: before the pull, both stages report the parallel layout and the RDMA byte counters of both cards have grown during the answer; then the cable is pulled by a person or its port is taken down, and the next question is answered sequentially. It writes link figures and the speed table. Prompt sizes and repeats stand in the script before its first run. The release proof requires the two sealed benchmark receipts from §20.3. A missing receipt, LOSS or OPEN keeps the feature out.

**Open points**

| Point | Who | What it blocks |
|---|---|---|
| The two limits of the link. Provisional: 25 Gbit/s and 50 µs | engine lead, from parallel against sequential on the cabled pair | the constants, not the tests: these read them |
| Form and size of the parallel part on disk; memory with locked buffers | engine lead | setup's download and the admission |
| The speed bar | the owner, after the table | nothing before that |

---

## 21. Open owner questions for 0.9.13 (written with defaults above)

Work goes on with the defaults; the owner may change any of them. Points that need a measurement and no word of the owner stand in the sections.

| ID | Section | Question | Default |
|---|---|---|---|
| **OQ1** | §13 | none left: the ruling of 2026-12-28 answers it | both switches off until the kit's verdict and the benchmarks before and after are there |
| **OQ2** | §15 | Which Macs and how many cables for the proof fleet? | the Mac Studio and two 64 GB M5 Pro minis, with two Thunderbolt cables in a chain (owner, 2026-12-28); nights while shared |
| **OQ3** | §15 | May the n-gram table stay in a file on the disk of the first Mac? | yes, with small mapped windows; the peak is measured on the pinned revision |
| **OQ4** | §17, §18 | May some matrices be held in 4 bits? | yes, as pinned today. It becomes the default pack only by the rule of #209 and stays experimental after it |
| **OQ5** | §19 | May an advisor box keep a smaller kernel reserve? | no, until the owner has read a long run |
| **OQ6** | §19 | When is the one allowed trial boot with DMA isolation off? | only in an hour that the owner is told of and agrees to; never in the product |
| **OQ7** | §20 | Names: `[advisor] spark_mode` and `advisor setup --mode` | as written |
| **OQ8** | §20 | The speed bar of the parallel advisor | none until the first table |
| **OQ9** | §14 | `experimental on` where another settings file is in force | refuse and name that file |
| **OQ10** | §16 | How long may `ragon node pair` wait with nobody there? | 60 s |
| **OQ11** | §18 | How the product knows that the pack has passed | a receipt in the package, bound to pack and program |
| **OQ12** | §20 | Does an option such as `--yes` count as consent to the root step? | no; setup asks a person, or stays sequential |
| **OQ13** | §20 | When does automatic parallel selection ship? | after both benchmarks pass; `sequential` is the forced override |
| **OQ14** | §13 | Do both Spark kits enter the repository, under `scripts/advisor_spark/`? | yes, without weights and large programs, which are named by hash |
| **OQ15** | §20 | How is the direct link measured, and for how long at most? | 256 MiB each way, 1,000 round trips of 4 KiB, 10 s |
| **OQ16** | §13 | May the pairs of the first night count beside those of the extension? | yes, as the extension's own reviewed rule says |
