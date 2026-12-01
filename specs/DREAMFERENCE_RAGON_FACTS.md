# Ragon Phone Conversations on Codex Memories

**Status:** spec only, nothing built. Direction set by the owner 12-02 00:40Z: Codex's memories (`features.memories`) are the plan, switched on for the owner's account after the 0.9.9.2 switch-over ("when in doubt do what Codex does"). A facts notebook is a possible later add-on (§7), built only if the measurement in §5 shows memories miss facts.
**Question asked:** important facts said in phone and app chats must survive compaction. How?
**Short answer:** compaction only shrinks what the model sees; the full thread stays on disk (COMPACTION §1). Codex's memories pipeline already reads old threads from disk, extracts per-thread notes with a model, consolidates them, and injects a summary into later threads. Use it, set it up for chat threads, and measure what it misses before building anything.

**Builds on:**
- Codex memories, read in the pinned source (`codex-rs/memories/README.md`, `config/src/types.rs` `MemoriesToml`, `core/src/memories/`), never patched.
- Ragon's switches today: Settings › Memories writes `features.memories`, `memories.use_memories`, `memories.generate_memories`, `memories.disable_on_external_context` through `config/value/write`; per-thread `/memories`; `memory/status|reset` (DESKTOP PARITY §2.14). The feature is **off** in the default configuration.
- Compaction ([RAGON_COMPACTION](./DREAMFERENCE_RAGON_COMPACTION.md)): the ledger hook (§10.1, §11.1) covers the tool trail; memories cover what the user said and decided.
- Per-account storage roots, cross-chat reading (release 0.9.9.2, job rel-0992; owner rulings 12-01 23:58Z, 12-02 00:12Z).
- The memories trial (`scratch/reports/memories-trial.md`): when it lands, its numbers replace the "to be measured" cells of §5; at the time of writing it is still running and this spec states no result from it.

## 1. How Codex memories work (from the source)

Two phases, run in the background when a **root session starts** (not ephemeral, not a sub-agent, state DB present):

- **Phase 1, per thread.** Picks recent eligible rollouts from the state DB: allowed interactive session sources, inside the age window, **idle long enough**, not already claimed, within a per-startup cap. A model reads the filtered rollout and returns a detailed `raw_memory`, a compact `rollout_summary` and a slug; secrets are redacted from the output.
- **Phase 2, global.** One lock; loads the top-N stage-1 outputs (ranked by usage count, then recency; unused for `max_unused_days` drops out); writes `raw_memories.md` and `rollout_summaries/` under the memories root, a git baseline; if the workspace changed, a consolidation sub-agent (no network, local writes only) updates `MEMORY.md`, `memory_summary.md` and skills.
- **Read.** When `use_memories` is on, a developer-prompt instruction points the model at the memory files, so recall is the model reading them (with citations parsed by `codex-memories-read`), not a program-selected injection.

Defaults (`config/src/types.rs`): `min_rollout_idle_hours` **6**, `max_rollout_age_days` **10**, `max_rollouts_per_startup` **2**, `max_raw_memories_for_consolidation` **256**, `max_unused_days` **30**, `min_rate_limit_remaining_percent` 25, `extract_model` and `consolidation_model` unset, `disable_on_external_context` as set by Ragon's switch.

What follows for phone chats:

1. **Freshness.** A conversation enters memory only after it has been idle 6 hours **and** a later root session starts. A fact said this morning is not in memories this afternoon; across threads it appears from the next day. Inside one long thread, memories do not help after compaction until the thread has gone idle, so for a thread that is never idle for 6 hours, they never help it at all.
2. **Throughput.** Two rollouts per startup bounds how fast a backlog is learned, and a chat hub that starts sessions rarely may starve phase 1.
3. **Not verbatim.** Phase 1 and 2 are model-written summaries; a fact can be paraphrased or merged. Recall is by the model reading a file, so a wrong or missing recall is possible. This is the owner's zero-wrong-recall rule (11-30, for the coordinator's memory) against a model-written store, and §5 measures it rather than assuming either way.
4. **Per account.** The memories root is under the Codex home (`codex_home/memories`). Whether each account has its own Codex home or its own memories root after rel-0992 decides whether the spouse's notes and the owner's can mix; this is a precondition (§3), not assumed.

## 2. Do phone threads enter memories at all? To check first

The pipeline takes "allowed interactive session sources" (`core/src/memories/`). Threads started by the chat hub and the web server go through the app server; whether their session source is on the list, whether they are marked ephemeral, and whether the thread's memory mode is `enabled` or `disabled` by default for chat threads decide everything. This is the first check in the trial, by looking at one real phone thread's row in the state DB (`memory_mode`, source) and one forced pipeline run. If phone threads are excluded, the minimum is one setting or one extension call (the `thread/memoryMode/set` method already exists in the app server's policy); a patch is the last resort (AGENTS rule: extension before patch).

## 3. The configuration Ragon sets

For the owner's account, after the 0.9.9.2 switch-over, through `config/value/write` (the same path as the existing switch), not by editing files:

| Key | Value | Why |
|---|---|---|
| `features.memories` | `true` | the feature |
| `memories.use_memories` | `true` | inject the read instructions |
| `memories.generate_memories` | `true` | new threads get extracted |
| `memories.disable_on_external_context` | `false` for the owner's phone account | the default `true` marks a thread "polluted" when web search or MCP was used, and a phone chat often does; a polluted thread yields no memory. To be settled by §5, since it trades facts for the risk of memorising web content |
| `memories.min_rollout_idle_hours` | start at the default 6; the trial tries 1 and 2 | the 6 h wait is the freshness gap of §1 |
| `memories.max_rollouts_per_startup` | try 8 | so a day of chats is learned at one startup |
| `memories.max_rollout_age_days` | try 30 | a fact from three weeks ago must still be reachable; default 10 |
| `memories.extract_model`, `consolidation_model` | the local model, unless the trial shows it summarises worse than the default | no data leaves the machine; check the no-egress audit with the feature on |

Preconditions: rel-0992's storage root lands first and each account has a separate memories root (otherwise the feature stays off for every account but the owner's, and the spouse's account is not switched on); the memories root is included in the account backup; the egress audit (`ragon-admin audit egress`) is clean with the feature on; the Memories page shows `memory/status` and Delete per account.

The owner's other accounts: **off** until the owner decides (question 3).

## 4. What the user sees

`/memories` per thread (already built) shows the status; Settings › Memories keeps the switches and Delete. Nothing new is added to the product for this spec. A user who wants a fact kept immediately can say so in a message; whether memories pick that up is part of the measurement (§5, "told to remember").

## 5. Measurement: planted facts

**Test set.** 12 phone-style conversations (two languages), each 40–150 turns, 15–25 planted facts each, placed at the start, middle and end, across the kinds people actually state: decisions, dates and deadlines, amounts, names of people and places with their relation, commitments, standing preferences. Distractors: look-alike dates, negations ("not moving to Berlin"), later corrections ("actually the 15th"), third-party statements, secrets (which must not appear). A truth file lists the exact quote and value of each fact.

**Arms.** (A) memories off, compaction only (the baseline of what is lost); (B) memories on with defaults; (C) memories on with the §3 settings. Conversations are replayed through the real chat hub, with the compaction limit lowered so each compacts once, twice, three times.

**Questions, per planted fact, asked in a fresh turn:**
1. in the same thread after 1, 2 and 3 compactions;
2. in a **new thread** the next day, after the idle wait and a startup (the cross-thread case, which is what memories are for);
3. in a new thread **before** the idle wait (expected to miss under defaults; the size of the gap is the number that decides §7);
4. for the facts the user said "remember that" about, in all of the above.

**Recorded per answer:** *recalled* (correct value), *wrong* (a value that differs from what was said, including an old value after a correction), *invented* (a fact the user never said), *missed* (said it does not know). Also the exact-quote check: does the memories file contain the user's words for it (a program check on `raw_memories.md` and the summaries).

**Bar** (stated before the run): recalled-with-correct-value on planted facts is reported by arm and by question; **wrong + invented = 0 over all answers** is the owner's rule and the gate to switching memories on beyond the owner's own account; on the owner's account it is switched on regardless (the owner's decision), with the measured numbers shown to them. Planted secrets must appear nowhere in the memories root (grep). Also reported: tokens added to each thread by the read instructions, the extraction and consolidation cost per day of chats in tokens and seconds, and phase 1 and 2 job outcomes (`succeeded_no_output`, `failed`).

**Results:** to be filled in from `memories-trial.md` and the run of this set. Until then the spec asserts no recall rate.

## 6. Release placement

The setting-only part (§3 for the owner's account) needs no code beyond what exists and goes in as an owner-run configuration after the 0.9.9.2 switch-over, with the §2 check and a forced pipeline run first. The set of §5 and any default changes (idle hours, caps) go in the release after the trial reports; proposed 0.9.11 for any Ragon-side change. 0.9.9.2 (a patch) and 0.9.10 (scope fixed) take nothing from this.

## 7. A facts notebook, only if the numbers ask for it

Not planned. It is built only if §5 shows memories miss facts that matter, and then only for the measured gaps, in this order of preference:

1. **A memories setting or extension**, not a parallel store: Codex's `extension-api` and the `memories/write` extension resources (pruned by retention) are the place, so the notebook is one more input to the same consolidation and the same read path.
2. What it would fill, by gap: **freshness** (a fact in the first 6 hours, and inside a thread that never idles): a turn-end writer that appends user messages the user asked to remember, or that match a closed rule list, to a small file in the account's memories root, read by the same instruction; **verbatim quotes**: stored as the user's own words with date and message id, the program keeping a quote only if it is a substring of a user message, so zero invented by construction; **secrets**: refused by program.
3. User control would be the existing memory controls plus a list and delete.

The design of that add-on is deliberately not written here: a design made before the numbers would be the parallel store this direction avoids.

## 8. Risks

- **Privacy:** model-written notes of everything said are a concentrated copy; they stay on the machine (`extract_model` local), per account, deletable with the existing Delete, in the account backup.
- **Pollution and drift:** a summary that mis-states a fact is repeated by every later thread; the daily use of `max_unused_days` lets stale notes expire, which may also drop a rare but important fact (question 5).
- **Load:** extraction and consolidation use the same model server as the chats; run only at session startup, which the measurement counts.
