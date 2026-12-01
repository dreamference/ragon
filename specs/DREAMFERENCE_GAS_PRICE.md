# Gas price: the order of service and token quotas

**Status:** the four rules of §1 are the owner's (2026-12-01) and fixed; everything else here is proposed; nothing is built. A CPU-only model of the scheduler, `scripts/gas_price_sim.py` (§9), gives the estimates below; they are model output, not measurements. Open points go to the owner as questions; the spec does not change a rule to avoid a consequence, it states the consequence (§8).

**Why now.** Under the paged default (ten sessions, batch 8, a pool of 8,192 pages of 64 positions), two 180K first turns in the ten-conversation HEAVY mix leave the second without a token for about 2,950 s, because the decode floor holds every long prompt's chunk for 3 s and long prompts read one at a time. Letting cold long prompts jump ahead was measured at 43.5 tokens/s of HEAVY output against the 45.6 gate. The gas price replaces that trade-off with one the client chooses per request.

**Builds on:** the engine's HTTP API and its `ragon` extension object (ragon-engine `specs/DREAMFERENCE_RAGON_ENGINE_API.md` §8), batching and the full-pool rules (`DREAMFERENCE_RAGON_ENGINE_BATCHING.md` §5), accounts and usage ([AUTH](./DREAMFERENCE_AUTH.md) §9, §10, §12), the one endpoint ([SINGLE_ENDPOINT](./DREAMFERENCE_SINGLE_ENDPOINT.md) §2.3, §2.4), automatic prefix sharing across all users of a node with tail-first eviction (decided 2026-11-29 for 0.9.10), Night Shift ([RAGON_NIGHT_SHIFT](./DREAMFERENCE_RAGON_NIGHT_SHIFT.md)).

## 1. The rules

1. **Every request carries a gas price**, set by the client on that request. The model is Ethereum before EIP-1559 (legacy transactions): the sender names one `gasPrice`, block producers order by it. When the client names none, the price is **1**.
2. **Token quotas.** A request's tokens count against its account's quota multiplied by its gas price: at price 2 the quota goes twice as fast as at price 1, proportionally.
3. **Scheduling is by gas price:** a higher price is served first.
4. **Within one price, strictly first come, first served.**

There is no waiting bonus (no aging) and no decode floor beyond what these rules give.

**Why not EIP-1559.** EIP-1559 splits the price into a protocol base fee, which is burnt and moves with demand, and a priority tip to the producer. A node has no protocol fee to burn, no market to discover a base fee, and one owner who sets the quotas; the split would add two numbers and a moving price where the owner asked for one number the client names.

**Prior art, one line each.**
- Ethereum legacy `gasPrice`: one sender-set number orders inclusion; nothing else does. This spec follows it.
- vLLM's priority scheduling (`--scheduling-policy priority`): requests carry an integer priority, the waiting queue is ordered by (priority, arrival), and running requests of lower priority may be preempted; there the smaller number is served first, here the larger.
- Strict-priority queueing (network switches, operating-system run queues): a lower class is served only when every higher class is empty, so it can wait without bound under steady higher load; that is the known cost, and this spec keeps it (§8.2).

## 2. The price on a request

| Where | Form | Notes |
|---|---|---|
| Request body, every route (`/v1/responses`, `/v1/chat/completions`, `/v1/completions`) | `"ragon": {"gas_price": 2}` | the body's form wins |
| Codex turn metadata | `client_metadata["x-codex-turn-metadata"]`, a JSON string with `ragon_gas_price` at its top level, beside `ragon_workload` | how the `ragon` client sends it (§3) |
| Absent | price 1 | rule 1 |

- **The value** is a JSON integer of at least 1 (and below 2^31, a parse bound, not a price limit). An integer keeps "the same price" exact for rule 4 and matches Ethereum's integer `gasPrice`. A value that is not such an integer is a 400 naming `ragon.gas_price` (the API's rule for a malformed known key); the turn metadata's value is checked the same way, because a price changes what the quota is charged. Prices below 1 are not offered, and no maximum price is a rule: whether an account may be capped is the owner's question (§13, Q3).
- **Output-neutral.** The price changes the order of service and the quota charged, never the tokens, logprobs or usage of a response: the API's guarantee for the `ragon` object stands. The API text "arguments that only make a request faster" becomes "arguments that change only speed and order".
- **Echo.** Every response carries `x-ragon-gas-price: <price served>`; a stream carries it in its headers.
- **The gate passes it through.** The model gate on port 8000 reads the price (for the quota, §4) and forwards the body unchanged; the primary of a group (SINGLE_ENDPOINT) does the same and orders its own waiting queue by the key of §5.1.

## 3. Who sets the price

| Client | How it names the price | Default |
|---|---|---|
| `ragon` (terminal and app) | the session's price: config key `gas_price`, environment `DREAMFERENCE_RAGON_GAS_PRICE`, and the slash command `/gas <n>` for the rest of the session (`/gas` alone shows the price and the quota left). The launcher writes `ragon_gas_price` into the turn metadata where it writes `ragon_workload` today, and only toward a server whose `/v1/models` says `owned_by: ragon-engine` | 1 |
| Sub-agents | inherit the parent session's price: they run in the parent's process and send its turn metadata. A sub-agent cannot name a higher price than its parent | the parent's |
| Night Shift | per task, `gas_price` in the task's settings; the task runs under the service account and is charged to the user who queued it (AUTH: Night Shift records the queuing user) | 1 |
| SWE-bench and other service jobs | the runner's config; the service account | 1 |
| Remote clients (SDKs, API keys, the phone and chat bridges) | the body field | 1 |
| Unauthenticated loopback (0.9.x only; refused from 1.0 by AUTH §10) | the body field, honoured; there is no account to charge (§4.5) | 1 |

Forks inherit the price (§5.6).

## 4. Quotas

### 4.1 Units

- A request's **charge** is `tokens × price`, in units called **gas**. Rule 2 fixes the multiplication; the tokens counted are the prompt tokens the server computed (prompt tokens minus `cached_tokens`) plus the output tokens. Cached tokens cost the node little, and a coding agent re-sends its whole conversation on every turn, so counting them would charge context size rather than work (§13, Q4).
- The charge is taken as the request runs: the prompt's computed tokens when its prefill ends, the output as it streams. A cancelled request is charged for what it computed.

### 4.2 Periods

Two windows per account, because Codex's headers carry two: a primary and a secondary window, each with its used percentage, its length in minutes and its reset time (`codex-api/src/rate_limits.rs`), which the gate answers with 0 today (AUTH §5.9). This spec gives them 5 hours and 7 days, each with its own limit in gas; the `ragon` client then shows the quota on its status line with no new screen. A limit of 0 means no limit.

### 4.3 Who has a quota

- **Per account, per group:** the primary keeps one ledger per account for the whole group; a request served by a secondary is charged to the same ledger.
- **Admins** set every account's limits (`ragon-admin node user quota <name> --5h N --week N`, and the admin UI, §7). New accounts get the node defaults of §10.
- **The service account** has no limit; work it runs for a user (Night Shift) is charged to that user.
- **Unauthenticated loopback** has no account and so no quota (§4.5).

### 4.4 At zero

- A new request from an account whose window is used up is refused with HTTP 429 and the body `{"error": {"type": "usage_limit_reached", "resets_at": <unix seconds>}}`, which Codex maps to its usage-limit error with the reset time (`codex-api/src/api_bridge.rs`), so the client says the limit is reached and when it resets.
- A request already running when the window runs out finishes and is charged in full; the balance may go below zero, and the overdraft is carried into the next window.
- Lowering the price is the way to make a quota last longer; the price never goes below 1.

### 4.5 Edges

- **A secondary's check cache.** A secondary keeps no accounts and checks credentials through a 60 s answer cache (AUTH). It sends each request's charge to the primary when the request ends and reads the balance through the same cache, so an account can overrun its window by up to 60 s of use on a secondary. Stated, not fixed: a tighter check would put the primary on every request's path.
- **Unauthenticated loopback** can name any price and is charged nothing. On a 0.9.x node anyone with a shell on the node can therefore outbid every account. From 1.0 the gate refuses unauthenticated model requests (AUTH §10) and the gap closes. Whether an account (or unauthenticated use) may be capped at a maximum price is the owner's question (§13, Q3), not a rule.

## 5. The scheduler, step by step

### 5.1 The key

Every unfinished request has a key **K = (price, highest first; then arrival, earliest first)**. Arrival is the moment the engine received the request; a request the scheduler pauses or preempts keeps its K. K is the whole order: the same key decides admission, seats, pages, prefill chunks and decode seats. The unit served is the request, not the conversation: a conversation's later turn is a new request that arrives when it is sent.

### 5.2 Admission (a seat and the pages)

1. Requests are admitted in K order. The head is admitted when a seat (`--batch`) and its pages (prompt pages plus two of growth, as today) are free or can be taken from requests ranked below it (step 2). While the head waits, nothing behind it is admitted (the 1,024-page overtake allowance is deleted: rule 4).
2. **Reclaim, lowest rank first, tail first, only what is needed:** entries of the prefix store that no request holds; then idle sessions, the one whose next turn is ranked lowest (or that has none) first; then running requests ranked below the head, lowest first. Pages go from the end of a sequence (tail-first eviction). A running request that loses pages is paused and goes back to the queue with its K; when admitted again it reads back what it lost. A seat is taken the same way: the lowest-ranked running request is paused and keeps its pages.
3. A prompt the whole pool could never hold is refused at once (400, `context_length_exceeded`), as today.

### 5.3 One step

- **The step's price** is the highest price among admitted requests that have a unit ready (a decode pass or a prefill chunk). **Only that price's units run in the step.** A lower price runs only in a step where no higher-priced unit is ready: between a higher-priced client's turns, or while its requests wait for pages held by still higher ones.
- **Decode seats:** every decoding request at the step's price, in K order, up to `--batch`.
- **Prefill:** the earliest-arrived waiting prefill at the step's price takes the next chunk, beside the decode pass on the side stream; when nothing at that price decodes, it reads alone at the full rate. It is never held: the decode floor is deleted (§5.8). One prefill at a time: the next one starts when the earlier one has read its prompt.
- **Within one price the decoders and the one prefill share the step** (rule 4 read as the order in which requests start and read, each request once admitted kept running). The stricter reading, in which a later request's prefill also waits until every earlier request at its price has finished writing, was modelled (`gas-serial`, §9) and is open (§13, Q1).

### 5.4 Preemption

A request ranked higher takes a lower one's seat and pages at once (§5.2); it never waits for a lower-ranked request to finish, and a lower-ranked request never takes anything from a higher one. Today's last resort (the request admitted last stopped with `kv_pool_exhausted` when every running request waits for a page) becomes: the lowest-ranked running request is paused and keeps its K. A request is stopped with that error only when it alone is running and the pool cannot grow it.

### 5.5 Shared prefix pages

Prefix sharing is automatic across all users and sessions of a node. A page several sessions share belongs, for reclaim, to its highest-ranked holder: a lower-ranked request's reclaim never frees it, and it goes only when its last holder gives it up. A shared page carries no price of its own and no quota: the tokens a request finds in shared pages are its `cached_tokens` and are not charged (§4.1).

### 5.6 Forks

The `n` choices of one request are one request with one K and one charge (`tokens` summed over the choices). A session forked from another (cheap forking) starts with no request of its own; each request sent on the fork carries its own price, and the request that makes the fork gives the fork its price until then. The pages the fork shares with its parent follow §5.5.

### 5.7 What does not change

Drafters, speculation and the output are untouched: a request's tokens are the same at any price. The context check, the 400 for a prompt that can never fit, cancellation and the idle-connection limit stay as they are.

### 5.8 What the gas price deletes (rule 1 of the engine's rules: a change deletes what it supersedes)

| Mechanism today | Why it goes |
|---|---|
| The decode floor (`--decode-floor`, `--prefill-max-hold`, the warm-append exemption, `--floor-side-chunk`, `--side-share`) | a fixed floor beyond the rules; §5.3 decides who runs |
| The oldest and the shortest waiting prefill taking turns, and a short prefill reading in another's hold | a later request served first at the same price (rule 4) |
| Several arrivals' short prefills forced ahead of the decode passes as one gang | the same; the earliest prefill at the step's price reads, alone when nothing at its price decodes |
| The 1,024-page overtake allowance at admission | rule 4 |
| Least-recently-used order of idle sessions in reclaim, and `--session-protect-seconds` | reclaim goes by K (§5.2) |
| SINGLE_ENDPOINT §2.3's round robin by user, the batch and interactive split, the one reserved typing seat and the 60 s promotion of batch work | K orders the primary's queue too; the promotion is aging. These were the owner's decisions of 2026-11-24, so their replacement is open (§13, Q6) |

## 6. The two mixes, worked through

HEAVY: 3 conversations of 2K, 3 of 30K, 2 of 100K, 2 of 180K, started one second apart, each sending its next turn (the same history plus a short instruction, 384 output tokens) as soon as the last ends. Its working set is about 10,530 pages against the pool's 8,192, so some conversation always reads again. ORDINARY: 4 of 2K, 4 of 30K, 2 of 100K (about 6,300 pages). The measured inputs of the model (§9) are the costs of today's engine on the GB10 with the paged default. Figures marked *model* come from `gas_price_sim.py`, which reproduces today's measured rows first (§9.2).

### 6.1 Both 180K first turns, HEAVY at one price (1/1)

- **Today (measured):** the second 180K's first token at 2,948 and 2,969 s in two repetitions and none in 2,991 s in the third; HEAVY output 52.1 to 52.8 tokens/s over the first 1,200 s.
- **Gas price, everything at 1:** rule 4 serves the ten first turns in arrival order, so the 180K turns, sent eighth and ninth, read before any later turn. *Model:* their first tokens at about 270 and 365 s. The cost: no floor holds the side stream, which is busy about 92 % of the time, and each decode pass beside a chunk takes 2.5 times as long; the ten conversations then go round in turn, and with a working set larger than the pool each round reads again what the round before evicted. *Model:* HEAVY output about 12 tokens/s against the 45.6 gate, and a 2K conversation's later turn waits about 190 s for its first token (today about 8 s measured), because it queues behind every earlier request's read. *Model,* with the second-turn re-read switched off or whole sessions evicted instead of tails (`gas_price_sim.py sensitivity`): output 10.8 to 12.4 tokens/s and the 2K later turns 188 to 275 s, so the drop comes from the round-robin re-reads of a working set larger than the pool and from the unheld side stream, not from the re-read. The model is calibrated on today's regime (side stream about 40 % busy, long conversations at one turn or fewer), so these figures are an extrapolation to be measured (§12). This is what rule 4 gives in this mix (§13, Q1).

### 6.2 HEAVY with the 180K conversations at price 2 (1/2)

The two 180K turns outrank everything: they take seats and pages from the price-1 sessions and read alone or beside each other's decode. *Model:* first tokens at about 60 and 155 s. Every price-1 conversation that had not finished its first read when they arrived gets nothing more for as long as they keep sending turns back to back, which this test's clients do; real clients pause between turns for tools and typing, and price-1 work runs in those pauses. *Model:* output about 16 tokens/s, all of it the two 180K conversations'. Rule 3 with no aging, stated plainly in §8.2.

### 6.3 Mixed prices and ORDINARY

- *Model,* ORDINARY at one price: output about 46 tokens/s (gate 43.3), cold 30K first tokens 31 to 105 s and 100K 155 and 210 s (today measured 128 to 459 s and 879 to 893 s or none), 2K later turns about 3 s. With no conversation larger than a third of the pool the round-robin re-reads of §6.1 do not occur.
- *Model,* mixed prices (alternating 1 and 2 within each size): the price-2 half gets every first token within about 100 s and later turns in about 1 s; the price-1 half gets nothing after the price-2 half arrives, for the same reason as §6.2.

## 7. Metrics and the admin view

- **Engine counters** (API §6), per price: requests waiting and running, prompt tokens computed, output tokens, the first-token wait (p50, p95, max), seats and pages taken by preemption, requests paused. A request's line in the server log names its price.
- **Gate:** per account, gas used and left in each window and the reset times; refusals at zero; the unauthenticated count per price (0.9.x).
- **Admin UI, "Gas and quotas":** every account's two limits, use and reset time, editable by admins; the queue now, by price and arrival, with each request's account, conversation size and wait; the last 24 h of gas per account and price. A user's Account page shows their own windows.

## 8. Consequences, stated plainly

1. **One price, a full pool: everybody waits in turn.** In HEAVY at price 1 the rules serve all ten conversations in turn, so the long first turns come in minutes instead of not at all, while output and the short later turns lose most of what the floor gave them (§6.1).
2. **Steady higher-price load stops lower prices.** Price-1 work gets nothing while price-2 work is always ready; nothing promotes a waiting request. A client that keeps a price-2 conversation busy can hold a node, and one price-2 stream decoding alone leaves the other seven decode seats idle, because a step runs only the top price (the `gas-fill` variant, §13 Q2, would fill them with lower-priced streams already writing).
3. **A later turn is a new arrival.** A conversation's next turn queues behind every earlier request at its price, however short its own read.
4. **Streams already writing are not protected at their own price.** A later request's prefill shares every step with them and slows each pass about 2.5 times while it reads; at a higher price it stops them until it has read and written.
5. **Price is a lever only with a quota behind it.** Unauthenticated loopback on 0.9.x and the service account pay nothing, so on those a high price costs nothing.

## 9. The simulator

### 9.1 What it is

`scripts/gas_price_sim.py` steps the scheduler in 50 ms ticks on the CPU, with no model and no GPU. `table` prints every mix (HEAVY, ORDINARY, both 180K conversations alone) at prices 1/1, 1/2 (the largest size at 2) and mixed (alternating within each size) under four rule sets: `today` (to check the model), `gas` (this spec), `gas-fill` (lower prices fill decode seats the step's price leaves empty) and `gas-serial` (the stricter reading of rule 4). `run MIX PRICES RULES` prints one run as JSON, with each conversation's first-token times and quota used; `sensitivity` runs HEAVY at one price under the gas rules with the second-turn re-read and the eviction rule switched. The case of the brief's two 180K first turns is the 180K column of the HEAVY rows; `both180`, the two alone, is an extra (alone, neither starves today). The `today` rows evict whole idle sessions, as today's engine does; the gas rows take pages tail first, as 0.9.10's eviction will.

Its inputs are measured costs of today's engine with the paged default: a decode pass of 66 ms plus 26 ms per stream and 60 ms per 100K tokens of context, 3.7 accepted tokens per stream per pass, 2.5 times as long beside a prefill chunk; a 1,024-token chunk in 0.8 s beside decode (0.4 s alone) plus 0.25 s per 100K tokens of depth; today's 3 s floor hold; the 30K, 100K and 180K conversations reading their whole history again on their second turn, as the engine's state checkpoints make them do. It does not model the time clients spend between turns, the prefix store or drafter switches.

### 9.2 Today's rules against the measured rows

| HEAVY, first 1,200 s | measured (3 repetitions) | model |
|---|---|---|
| output, tokens/s | 52.1 to 52.8 | 52.8 |
| cold first token 30K, s | 132-133 / 223 / 338-340 | 111 / 218 / 324 |
| cold first token 100K, s | 766-770 / 1,198-1,212 | 704 / 1,086 |
| cold first token 180K, s | 2,054-2,108 / 2,948-2,969 or none | 1,796 / 2,499 |
| 2K later-turn median, s | 7.7 to 8.2 | 4.2 to 4.8 |

ORDINARY: output 48.5 to 51.7 measured, 51.7 model; 2K later-turn median 16.6 to 17.2 s measured, 15 to 16 model. The model reads long prompts 10 to 15 % faster than measured and puts short later turns at about half the measured wait; it does not reproduce today's unbounded wait of a 30K re-read that is neither the oldest nor the shortest prefill in ORDINARY. `tests/test_gas_price_sim.py` pins these within tolerances, and checks the rules in the model: a higher price first, arrival order within a price, quota as tokens times price, and price 1 waiting while price-2 work is ready.

## 10. Config keys

| Key | Where | Default | Meaning |
|---|---|---|---|
| `default_quota_5h`, `default_quota_week` | node config (`[quota]`), on the primary | 0 (no limit) | the limits a new account gets, in gas |
| per-account `quota_5h`, `quota_week` | accounts store on the primary | the defaults | set by admins |
| `gas_price` | the `ragon` client's config; `DREAMFERENCE_RAGON_GAS_PRICE` | 1 | the session's price |
| `gas_price` | a Night Shift task's settings | 1 | the task's price |

The default price 1 is a rule, not a setting; a maximum price per account or per node would come with the owner's answer to Q3. The engine flags of §5.8 are deleted.

## 11. Build rows

Each row has one test that must pass; none is built yet.

| Row | What | Test |
|---|---|---|
| G1 engine, CUDA (GB10) | parse `ragon.gas_price` and `ragon_gas_price`; K in admission, reclaim, seats and the step; pause and resume; counters; delete §5.8's engine mechanisms and flags | host test without weights: the scheduler policy replays §6's mixes on a clock and asserts the four rules; then HEAVY and ORDINARY at 1/1 and 1/2 on a GB10, greedy output identical to today's per request |
| G2 engine, HIP (Windows, AMD) | the same policy headers in the HIP build | the same host test in the Windows build, and ORDINARY at 1/2 on the AMD box with identical output |
| G3 engine, Metal | the same policy in the Metal engine's scheduler | the same host test on macOS, and two conversations at 1/2 on the Mac with identical output |
| G4 gate and quota service | the gate reads the price, charges gas, refuses at zero with 429, fills Codex's usage headers; the accounts store gets limits and a ledger; secondaries report charges | a fake engine: a price-2 request charges twice a price-1 one; the 429 at zero with its reset time; the headers' percentages |
| G5 client | `gas_price`, the environment variable, `/gas`, the metadata key, sub-agents' inheritance, Night Shift's task key | the launcher sends `ragon_gas_price` only to a ragon-engine server, and a sub-agent's request carries its parent's price |
| G6 admin UI | the "Gas and quotas" view and the Account page's windows | an admin edits a limit and the store has it; a user sees only their own |
| G7 the one endpoint | the primary's waiting queue ordered by K; SINGLE_ENDPOINT §2.3 updated (after Q6) | two users' requests at prices 1 and 2 leave the primary's queue in K order |

## 12. Test plan

- **Without weights (every change):** the scheduler policy's host tests (G1 to G3) assert the rules on recorded sequences: a higher price is admitted, read and decoded first; same-price requests start in arrival order; reclaim takes from the lowest rank, tail first; a paused request keeps its K. The simulator's test (§9.2).
- **With the real model (before a default changes):** HEAVY and ORDINARY at 1/1, 1/2 and mixed on a GB10, 3,000 s, three repetitions: output over the first 1,200 s, every conversation's first-token times, gas charged per conversation against tokens times price, 0 errors; greedy output per request identical to today's; the same under the small pool (8,192 MB), where a 180K prompt is still refused at once.
- **Memory pressure:** pause and resume under a full pool: no running request is lost, every paused request finishes, and pages held by higher ranks are never taken.
- **Quota:** the gate's tests with a fake engine (G4), and one end-to-end run of `ragon` at price 2 that shows the quota in Codex's status line.

## 13. Open questions (asked of the owner 2026-12-01)

1. **Q1, one price under a full pool:** build as ruled and measure first (recommended), accept the drop and gate by price, let short follow-up turns go ahead within a price, or the stricter one-at-a-time reading (§6.1, §5.3).
2. **Q2, steady higher-price load:** keep price 1 waiting (recommended, with caps from Q3), or let lower-priced streams already writing fill the decode seats the top price leaves empty (`gas-fill`).
3. **Q3, caps:** a per-account maximum price set by admins with unauthenticated loopback capped at 1 and no prices below 1 (recommended), no caps, or prices below 1 for background work.
4. **Q4, tokens counted:** computed prompt tokens plus output (recommended), all prompt tokens plus output, or output only.
5. **Q5, periods and zero:** 5-hour and weekly windows with Codex's usage-limit refusal at zero (recommended), one daily window, or serving at zero only when nothing else waits.
6. **Q6, the one endpoint:** the gas price replaces SINGLE_ENDPOINT §2.3's fairness rules and quotas ship in version 1.0 (recommended), the primary keeps round robin by user, or quotas after version 1.0.
