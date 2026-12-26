# Ragon Advisor Node: a dedicated DGX Spark that runs a larger model from SSD and advises the main model

**Status:** *Proposed 2026-12-07 for 0.9.11, with the owner's rulings of 2026-12-08 in §0.1b; nothing built:* a dedicated second DGX Spark serves one large open model whose weights are read from its SSD, and the sessions of the main model ask it for advice when they are stuck and for a verdict before they finish. The document replaces the earlier on-hold draft (a Flash-Next advisor that fits in memory, written for the first release it was proposed for); §1.2 lists what was kept and what is replaced. The owner's answers of 2026-12-07 to questions Q101 to Q106 are folded in (§0.1, §0.3); the one coordinator default left is question Q104, which the owner may veto.

**Builds on:**
- the client and node split, the advertised TXT records, `node.json`, pairing and `ragon-admin node set` ([RAGON_NODE](./DREAMFERENCE_RAGON_NODE.md));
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
- Splitting one model across two DGX Sparks (a linked pair); this document needs one box.
- An advisor on any platform but DGX Spark in 0.9.11 (§7).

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

A search of `ragon-rs/` and `dreamference/` for the word "advisor" finds no advisor feature. The hits are unrelated: advisory file locks and the fleet monitor's "advisory" peer answers, which mean an unverified identity. Therefore:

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
| **Advisor node** (serves the large model from SSD) | **yes, the only one in 0.9.11** | no | no | no | no | no |
| **Session that uses an advisor** (client side: hooks and `ragon advise`) | yes | yes | yes | yes | yes | yes |

The advisor node is a DGX Spark only in 0.9.11: the large models are measured and tuned for its memory and SSD, and no other platform has a gate box with the disk for it. The client side is a hook and an HTTP request, so every node platform's sessions can use one; each platform's gate runs a stub-advisor test of the hooks (ADV-N2, ADV-T1) on its own box class. A session on a Windows or macOS client that cannot run the hook command is reported by `ragon advise --status` and runs as today.

Requirement:
- **ADV-P1.** On each platform's gate box a session with a stub advisor consults, receives the answer and, with the stub made slow, ends its wait at the limit.

### 7.1 Three Macs

`[features] advisor_mac_chain` (off by default) spreads one model over three paired Macs, one stage each. The rules of the pair hold for it: the keys of the pairing, one answer at a time, a healthy advisor only while every stage is. A session that gets no answer goes on and says so in one sentence. Speed and memory are measured later; the switch stays off until 120 recorded answers come back the same.

## 8. Fleet and install

- The advisor box is provisioned as any further DGX Spark in the fleet (RAGON_FLEET): first-boot wizard, `node provision`, pairing. The install adds no software specific to the advisor; the model is the assignment.
- **The owner steps:** done for the start. A fleet DGX Spark serves as the advisor box for now (A20); it stops being a test box for the main model while it serves the advisor, and a further DGX Spark is decided after the measurements. The owner named the three models on 2026-12-08 (A17), so AD0 runs on them; the owner confirms the two or three candidates for AD2, AD6 and AD7 with AD0's numbers in hand. The owner also says how large the box's SSD is, because §4.1's size bound is the disk.
- Nothing is bought, moved or switched by this document.

## 9. Out of scope

- A linked pair of DGX Sparks serving one model, and any advisor on a node that is not a DGX Spark.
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
