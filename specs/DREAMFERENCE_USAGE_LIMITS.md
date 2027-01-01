# Usage limits and cost reports

**Status:** the four rulings of §1 were decided by the owner on 2026-12-24 and are fixed; the rest is this spec's proposal, and §13 lists what is still open. Nothing is built. **Release:** 0.9.13. **Tracker:** [#2242](https://github.com/dreamference/ragon-tracker/issues/2242).

**Builds on:** the primary's one queue ([FRONTDOOR](./DREAMFERENCE_FRONTDOOR.md) §2.4), accounts and the usage table ([AUTH](./DREAMFERENCE_AUTH.md) §9), the groups and limits of Admin ([RAGON_ADMIN_UI](./DREAMFERENCE_RAGON_ADMIN_UI.md) §12.4), roles from directory groups (tracker #2232, #2233, specified separately in [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md)).

MUST and SHOULD are meant literally. Every MUST has a number and one named test (§11). `[E1]` to `[E4]` are the rulings of §1. A statement that something exists today was read in the code of next/0.9.12 at commit 2e80790d23; nothing was run for it.

## 1. The rulings

| # | Ruling of 2026-12-24 |
|---|---|
| E1 | The limited unit is **tokens per day and per month, per user and per group**. The groups come from the group mapping of 0.9.13. Tokens read and tokens written both count, weighted. |
| E2 | At the limit: the **slow lane**, never a hard stop by default. Requests keep working but wait behind everyone under budget, and the client says so. An admin may switch a group to a hard stop. |
| E3 | The report: usage per group and person, per day and month (tokens read and written, sessions, active hours, share of the cluster), the cost at a rate the admin sets, and the saving against a cloud list price. CSV export. |
| E4 | Each person sees their own usage and remaining budget. Viewers and admins see everything. Session content is never in a report. |

They replace the ruling of 2026-11-24: "no per-user or per-key limits in 1.0; limits stay 3.0". §12 lists every text that carried it.

### 1.1 Terms

| Term | Meaning |
|---|---|
| **New tokens** | Prompt tokens the model server had to compute. |
| **Cached tokens** | Prompt tokens it found in the session's history or in a shared start, and did not compute again. |
| **Read tokens** | New plus cached. |
| **Written tokens** | Everything the model generated, its reasoning included. |
| **Units** | The weighted sum of the three (§3). Budgets are in units. Screens say "weighted tokens". |
| **Budget** | A number of units for a day or a month, of one person or of one group. |
| **Slow lane** | The place in the queue behind everyone who is under budget (§5). |

## 2. What exists today, and what is wrong with it

| Exists | Where | Problem for this spec |
|---|---|---|
| A `usage` table per day, user and client kind | `accounts_store.py`, `record_usage` | Only tests write to it |
| The routing log: tokens per finished request | `group_endpoint/routing_log.py` | Written only while the cluster has nodes or a cap is saved, so a single machine counts nothing ([#2247](https://github.com/dreamference/ragon-tracker/issues/2247)). It drops lines on purpose when the disk is slow, holds two files of 16 MiB, and has no cached tokens. It cannot carry a budget |
| Usage per API key and day | `model_gate_key_usage.py`, `model_gate_key_meter.py` | Only for keys, only with the Claude API on; no cached tokens. Its meter already estimates an answer that ended early |
| `sessions` and `tokensPerDay` for a user, a group and the fleet | `accounts/groups.py`, Admin's Accounts page | Saved but never enforced: `ragon-rs/web/src/limits.rs` has no caller outside its tests ([#2249](https://github.com/dreamference/ragon-tracker/issues/2249)). Raw tokens, no month, and a group's number is a default for each member, not a shared total. This `sessions` is not FRONTDOOR's cap `K`, which is one number for the cluster and is enforced |
| Admin's usage page and its CSV | `accounts/usage.py`, `admin/pages/usage` | No split into read and written, no cost, no share; removed people and service accounts are left out, so shares would be wrong |
| The place in the queue | `/ragon/v1/queue`, `ragon-rs/queue` | Says a position, not why it is long |
| Codex's limit headers and usage answer | `model_gate_compat.py` | Always say 0 % used |

## 3. What a token weighs

`units = (1 × new + 0.1 × cached + 5 × written) × price`

`price` is 1. It is the place where a gas price ([GAS_PRICE](./DREAMFERENCE_GAS_PRICE.md) rule 2) would enter if it is built.

| Kind | Default weight | Reason |
|---|---|---|
| New | 1 | The base. Many prompt tokens are computed in one step. |
| Cached | 0.1 | Costs the server almost nothing. An agent sends its whole conversation again with every step, so at weight 1 a budget would measure the length of a conversation, not work. It is not 0, because a long history occupies memory that others could use. |
| Written | 5 | Written one step at a time, and the request holds its seat all the while. A seat is what people wait for. |

The proportions also follow the custom of hosted APIs, which charge several times more for a written token than for a read one and about a tenth for a cached one. So a budget here means about the same as one there. They are a convention, not a measurement of Ragon's hardware; work item W18 measures the seat time of each kind, and a default changes only if it is wrong by more than a factor of two.

**Example.** One agent step with 100,000 prompt tokens, 95,000 of them cached, that writes 1,000 tokens costs 5,000 + 9,500 + 5,000 = 19,500 units. Without weights it would be 101,000.

- **UL-1.** The ledger MUST store the three raw counts beside the units, so that a report never has to work back from a weighted number. Units are kept as whole hundredths, which the two decimals of a weight make exact, and are rounded only when shown.
- **UL-2.** An admin MAY change the weights (0 to 100, two decimals, one set per cluster). A change MUST apply only to requests that end after it. Units already charged stay, and the report names the day of each change.

## 4. Counting

### 4.1 Where

The primary's gate counts, at the end of every model request, for every client and every way a request can take. Nodes count nothing: they do not know the user (FRONTDOOR R17).

- **UL-3.** Every model request on `/v1/responses`, `/v1/chat/completions`, `/v1/completions` and `/v1/messages` MUST be charged exactly once, whether it goes through the FrontDoor or straight to the primary's own engine, and on a primary with no nodes. On a WebSocket each `response.create` is one request: it is admitted, given its lane and charged by itself, also when one connection stays open over midnight. A `/v1/messages` request that needs several calls of the model is one request with the sum of the calls that were answered; a call the engine refused for its length counts nothing.
- **UL-38.** The gate MUST pass on only the paths of a closed list, compared after the path is normalised (a slash at the end, letters written as `%xx`). Every path that makes the model work is on it and subject to the access policy and the meter, including UL-15 for requests without an account where FRONTDOOR OP23 permits them; any other is refused.
- **UL-4.** The numbers MUST come from the engine's own usage report. An estimate, made as `ModelGateKeyMeter` does today, is used only where the person stopped the answer or a complete answer has no report, and the ledger counts the request as estimated. Embedded files and images count nothing in an estimate, in whatever field they stand.

Search, image search, speech, embeddings and files are not counted in the first version, and no budget slows them.

### 4.2 Who pays, and for what

| Case | Charged |
|---|---|
| The person stops an answer | What was read and written until then |
| A node dies and the primary retries | Only the attempt whose answer the client got |
| An answer ends with an error of the cluster | Nothing |
| A request is refused, or its wait ends in the queue | Nothing |
| The primary moves a session to another node, which reads the history again | The part the session had already read counts as cached |
| A node dropped an idle history, or the primary restarted | As the engine reports it: the history is new once |

- **UL-5.** A failed attempt MUST NOT be charged, and neither MUST an answer that the cluster ended with an error: also when it began with status 200, was cut in the middle, or carries a usage report beside its error. The person did nothing wrong, and the retry is charged.
- **UL-6.** When the primary places a session away from its home (FRONTDOOR rule 2c, a dead or draining node), `cached` MUST be the larger of the engine's number and the prompt length of the session's last complete request, and at most the prompt length of this one; `new` is the rest. The cached part of an estimate is found the same way.

This is a credit, not a measurement: the primary holds no text, so after a shortened conversation it can credit a little too much, in the person's favour. The primary keeps the length per session beside the session table. It outlives the removal of the home node, and a fork starts with its parent's. Where it is missing (a request without a session id, a restart, an entry pushed out by newer ones), the engine's report counts as it is.

### 4.3 Whose budget

| Work | Charged to | Notes |
|---|---|---|
| Terminal, web, desktop, IDE | the person signed in | sub-agents count with their session |
| API keys | the key's owner | no budget per key (§10) |
| Phone bridges and chat groups | the person whose pairing runs the turn | the bridge's key belongs to that person's binding |
| Night Shift and automations | the person who queued or owns them, by UL-36 | background class; a run over midnight charges each request to the day it ends |
| The advisor | the person whose session asked, by UL-36 | same weights; its own line in the report, because it runs on its own pool. It is counted once its calls go through the primary (FRONTDOOR item 28); until then the report says "advisor not counted" |
| Service accounts: benchmark runs, scripts, nodes | the service account | the cluster default does not apply; an admin may give one its own budget or put it in a group |
| Requests without an account | the line "No account" | see UL-15 |

- **UL-7.** Work done on behalf of a person MUST be charged to that person, not to the service that carries it.
- **UL-36.** A service that works for a person MUST show a short-lived token that the primary issued for that person and that task, as cloud tasks do today. It names the person and the pool (model or advisor). A name in a header alone MUST change nothing: otherwise anyone could spend another's budget. Night Shift uses the node's service key today and names nobody; until W5 changes that, its work stands under "Service accounts" and no budget holds it.
- **UL-8.** Each charge MUST carry the budget group the person was in at that moment. Moving someone to another group does not move past usage; the person's own total goes with them. A service account in a group counts in that group.

### 4.4 The ledger

One file on the primary, written only by the gate and read by Admin:

- `usage_days`: budget day, person, group, source, class (interactive or background), pool (model or advisor); requests, estimated requests, new, cached, written, units.
  The source is one of a closed list: `terminal`, `web`, `desktop`, `ide`, `phone`, `night_shift`, `automation`, `api_key`, `other`. What a client calls itself is never stored: it is free text and could name a tool or a repository.
- `usage_sessions`: budget day, person, a keyed digest of the session id. It answers "how many different sessions" for any period and cannot be turned back into an id.
- `usage_active`: person and today's active hours. At the end of the day only their number is kept.

Rules:

- **UL-9.** Counting MUST NOT delay an answer. Totals are kept in memory and written to disk about once a second as sums, so a slow disk makes the next write larger and loses nothing. A crash may lose the last second or two.
- **UL-10.** After a restart the primary MUST load today's and this month's totals before it decides any lane.
- **UL-11.** A fault in the counting must not become the hard stop that E2 rules out, so model requests MUST be served, and Admin shows a red line until it is repaired. `limits.rs` refuses today; this replaces it.
  - The ledger cannot be read or written: the totals in memory go on counting and deciding. After a start without readable totals, everyone is in the normal lane.
  - The limits cannot be read: the last ones that could be read hold. If there are none since the start, everyone is in the normal lane.
- A node that joins, leaves or dies changes nothing here: the ledger is on the primary, and budgets do not shrink with the cluster.
- **UL-39.** The ledger, the budgets and the settings of this spec MUST be part of the primary's backup and come back with it. After a restore, usage since the backup is missing, and the report MUST show the gap. The backup holds only the account store and the settings file today.
- Rows are kept 400 days, as Admin's counters are today. Counts are not telemetry: [OBSERVABILITY](./DREAMFERENCE_OBSERVABILITY.md) carries no person, and its export never contains the ledger.

### 4.5 Days and months

- **UL-12.** Budgets MUST restart at midnight of the calendar day and of the first of the month in the **cluster's time zone**, one named zone that Admin shows beside every limit. It starts as the primary's own zone. A day has 23 or 25 hours when the clocks change. Unused budget is not carried over, nor is an overdraft.
- A request is charged to the day in which it ends.
- A changed zone takes effect at the next midnight. If the machine's clock is set back over midnight, charges stay on the newer day until the clock reaches it again, for 24 hours at most; after that the clock is believed.

## 5. Budgets and the slow lane

### 5.1 Which budgets apply

| Budget | Set on | Meaning |
|---|---|---|
| Person, day and month | the person; else "each member" of their group; else the cluster default | the first one that is set counts, for day and month separately |
| Group, day and month | the group | **shared**: what all members use together |

A budget that is set nowhere is no limit. 0 is a limit: everything goes to the slow lane.

- **UL-13.** A person MUST be over budget as soon as any one of the up to four budgets that apply to them is used up, and under budget again as soon as none is: at a reset, or at once when an admin raises the number.
- A person has **one budget group**. Admin orders the groups, and the first one that matches counts, so nobody is charged twice and the groups' shares add up to the whole.
- A group's members are entered by hand, as today, or the group is **linked** to a directory group.
- **UL-37.** A linked group's members MUST come only from the claim in the token, at sign-in and at each re-check of #2233, as roles do (ENTERPRISE_AUTH D1). A group that the directory pushes assigns nobody; its removal of a person only causes the re-check at once. Otherwise a stolen provisioning token could put everyone into a group that stops. A claim that cannot be read changes nobody's group. While company sign-in is off, links count for nobody, and the next matching group or the cluster default applies.
- A limit is checked when a request asks for a seat. Requests already running are not counted yet, so a person can pass a budget by what they have running at that moment. FRONTDOOR's `K` bounds the sessions, not the requests within one: with many sub-agents at once the bound is the seats of the cluster. Everything is charged at the end, and the next request waits.
- Only admins set budgets. **UL-14.** Every change of a budget, a weight, the zone, a rate, a link or the action at the limit MUST be audited with the old and new value. Linking a group to the directory, and switching a group to stop, MUST need a live human Admin session and the second step, as the role mapping does (ENTERPRISE_AUTH R9); an Admin key cannot do either.

**After the upgrade nothing is limited.** Counting starts with the first start of 0.9.13; no budget is set.

- **UL-24.** The old `tokensPerDay` numbers were raw tokens and never had an effect. The upgrade MUST keep them as suggestions that do nothing until an admin confirms them.

### 5.2 The slow lane in the queue

FRONTDOOR §2.4.3 orders waiting requests by class, then by the person served longest ago, then by age. The lane goes in front of all three:

1. **normal lane before slow lane**;
2. within a lane, the order of §2.4.3 unchanged: interactive before background, people take turns, oldest first.

So a background request of someone under budget goes before a typed request of someone over budget. That is what "behind everyone under budget" says.

- **UL-16.** A slow-lane request MUST NOT be sent to a node while a normal-lane request is waiting that fits this node and is below its user's cap `K`. That includes one that still waits for its busy home (rule 2b): the free seat elsewhere is kept for it, for `W_home` (5 seconds) at most.
- **UL-17.** Waiting MUST NOT lift a request out of the slow lane. The promotion of background work after `W_up` (OP8) works within a lane only.
- **UL-18.** Without anyone else waiting, a slow-lane request MUST be sent at once while a node has a seat for it (UL-19), and it then runs at full speed. The lane orders the queue; it never slows an answer that has begun, and it never cancels one.
- **UL-19.** The slow lane MUST leave the reserved typing seat free: a node has a seat for a slow-lane request only if `R(n) < C(n) - S`, typed or not, however long it has waited. Otherwise long answers of the slow lane could fill a node just before someone under budget types. So a node with three seats or more keeps one empty even when only the slow lane has work. On a node with fewer seats `S` is 0, and someone under budget may have to wait there for one running answer of the slow lane.
- **UL-20.** A slow-lane request MUST be allowed to wait as long as a background one (`W_queue`, 30 minutes), typed or not, and Ragon's own clients MUST wait that long too while the queue still names their place; today they give up after 15 minutes without an answer. After the 2 minutes of a typed request the slow lane would be a hard stop in disguise on a busy afternoon. When the 30 minutes end, the error says that no seat came free for the slow lane and that the budget is used up. Other tools may give up earlier by their own time limit.
- **UL-21.** The lane MUST be looked up again whenever the queue is run, and the queue MUST be run at each reset and at each change of a budget. So a waiting request leaves the slow lane at midnight or at a raised budget, and enters it when the budget runs out while it waits. A request that leaves the slow lane keeps at least 2 more minutes to wait: its shorter normal wait must not end it on the spot.
- **UL-22.** As soon as any budget is set, every model request MUST go through the queue: on a primary **with no nodes**, as it already does when an admin saves a cap, and also those that only the primary's own engine can answer (adapters, old-style `functions`, very large bodies, the WebSocket). These take a seat without waiting today and would pass everyone.
- The place in the queue that a client is told counts the lane too.

These properties amend FRONTDOOR's R24 (no idle seat) and R25 (fair share). R25 holds within a lane. R24 holds for the normal lane; for the slow lane "has a seat for it" means UL-16 and UL-19.

**The cost, stated.** While people under budget keep the cluster full, the slow lane does not move. No share is reserved for it: a floor would mean that someone under budget waits behind it, against E2. §13 question 3 asks the owner about it.

### 5.3 The hard stop

An admin may set "At the limit: stop" on a group. It then holds for every member of the group, whichever of their budgets is used up.

- **UL-23.** A new or waiting request of a stopped person MUST be refused with an answer that clients do not repeat, and MUST name the limit and the time of the reset. A running answer finishes and is charged.

| Route | Answer |
|---|---|
| `/v1/responses`, `/v1/chat/completions`, `/v1/completions` | 429, `{"error": {"type": "usage_limit_reached", "code": "usage_limit_reached", "message", "resets_at"}}`, `resets_at` in Unix seconds; Codex reads this type as a used-up limit and does not repeat the request |
| the WebSocket of `/v1/responses` | the same answer before the connection is upgraded; after that `{"type": "error", "status": 429, "error": {…}}` with the same `error` (including `usage_limit_reached` and `resets_at`). The client shows the reset time and does not repeat the request. The connection stays open |
| `/v1/messages` | 429, `rate_limit_error`, with the same message |

HTTP replies carry `Retry-After` with the seconds to the reset and `x-should-retry: false`. Signing in, reading old conversations and the own usage page keep working.

### 5.4 Requests without an account

A primary with no nodes may serve requests without an account (FRONTDOOR OP23).

- **UL-15.** While any budget is set, requests without an account MUST go to the slow lane, and MUST be refused while any group is set to stop, with 401 and a message that asks to sign in (there is no reset to wait for). Otherwise signing out would be the way around a budget.

Someone could also create a second account. The cluster default applies to it at once; whoever sets budgets SHOULD close open registration, and Admin says so beside the limits while it is open.

## 6. What a person sees

- **UL-25.** The client MUST say when a person is in the slow lane, why, and until when. Example: "Slow lane: your group's budget for today is used up. You wait behind others when the cluster is busy. Resets at 00:00."

| Client | Under budget | From 80 % | In the slow lane |
|---|---|---|---|
| Terminal | `/status` shows used and left, day and month | one line, once per day and budget | the status line shows "Slow lane"; the notice once per day; while waiting "Slow lane, place 3 in the queue" |
| Web, desktop, IDE | the Usage page (§7.1) | the same line | a mark beside the model name, the notice, the place in the queue |
| Phone bridges | – | – | one message a day, with the first answer that had to wait |
| Night Shift, automations | – | – | the run's report says that it ran in the slow lane |
| Other tools | headers | headers | headers |

How it gets there:

- `GET /ragon/v1/queue` also answers `lane` and `reason` (`person_day`, `person_month`, `group_day`, `group_month`, `no_account`).
- Every model answer carries `X-Ragon-Lane: normal` or `slow`.
- Codex's limit headers carry real numbers instead of 0: the primary window is the day, the secondary one the month, each with the percentage of the person's own budget and its reset time. A group's budget appears in them only as 0, 80 or 100 (UL-32), and the higher of the two is sent. Without a budget they stay as they are now.
- **UL-26.** In the slow lane the usage answer MUST keep `allowed: true` and `limit_reached: false`, and the percentages stop at 100. The Codex source that was read for this spec only warns by percentage and does not stop sending at 100 %. W10 checks that on the pinned client first.
- The usage answer under `/backend-api/` names a person's numbers only after the full check of the credential. It is built today from the token's text, which is enough only as long as every number in it is 0.
- The text exists in every language the client has.

## 7. The report

### 7.1 One's own

**Account → Usage**, `ragon usage` and `GET /ragon/v1/users/me/usage`: today and this month, the last 30 days, tokens new, cached and written, units, sessions, each of the person's own budgets with what is left and its reset, the lane, and which work was counted (the sources of §4.4). Of the group's budget it shows one of three steps, "below 80 %", "80 % or more" or "used up", and the reset. The page says who else can see these numbers.

### 7.2 Everyone's

**Admin → Usage**, for admins and viewers. A period of days or months, by group, by person, by day or by month, with a filter for one group or person.

| Column | Definition |
|---|---|
| Tokens new, cached, written | the raw counts |
| Weighted tokens | the units charged |
| Sessions | different sessions with at least one request in the period; a request without a session id belongs to none. Sub-agents count with their parent |
| Active hours | clock hours with at least one **interactive** request, per person and day, then added up. Night Shift makes nobody "active" at night |
| Share of the cluster | the row's units divided by the units of **all** work in the period: service accounts, "No account" and former people included |
| Budget used | percent, for the current day and month |
| Group | a person who changed groups in the period has one row per group |
| Cost | units / 1,000,000 × the admin's rate |
| Cloud price | new, cached and written tokens / 1,000,000, each × its cloud list price |
| Saving | cloud price − cost; it may be negative and is shown as such |

- **UL-27.** The rows of a report, grouped by person, by group or by day, MUST add up to the same totals of tokens, units, cost and cloud price, the lines "Service accounts" (those in no group), "No account" and "Former people" included.
- **UL-28.** Rates and list prices have a first day. A report MUST use the one in force on each day, so a new rate does not change last month's report.
- The rate is one number per million weighted tokens in a currency the admin names. It is the admin's own figure: power, hardware, people, whatever they include. Without a rate the cost and saving columns are absent.
- The cloud list price is three numbers per million tokens with a name and a date. Ragon ships a small table dated with the release, as [BACKLOG](./DREAMFERENCE_BACKLOG.md) item 5 already decided for the cost saved per session, and an admin may enter their own. **UL-29.** Ragon MUST NOT fetch prices: the table comes with the release or from the admin, also without an air gap. The saving column appears after the admin has chosen the price to compare with.
- The page calls the saving an estimate: another model would have written other answers, and hosts count tokens and caches differently. If the two currencies differ, there is no saving column.

### 7.3 The export

`node.user.usage-export` gives the same rows as a CSV file, made by the primary: UTF-8, comma, a header line, decimal point, ISO dates. Columns: `period, group, person, requests, requests_estimated, tokens_new, tokens_cached, tokens_written, weighted_tokens, sessions, active_hours, share_percent, cost, cloud_price, saving, currency, time_zone, price_list, price_list_date`.

- **UL-30.** Names that a spreadsheet would read as a formula MUST be made harmless, as the present export does.
- The file is made on demand. Ragon sends no report anywhere.

## 8. Privacy

- **UL-31.** No report, export, ledger row or API answer of this feature MUST contain session content or anything that points to it: no prompt, answer, title, file, path, folder, repository, tool or command name, and no session id.
- **UL-32.** A user MUST NOT get another person's numbers from any route, nor the names or numbers of the group's other members. That covers the usage answer and the limit headers of §6. A number for the shared budget would give a colleague away: in a group of two, the group's percentage less one's own is the other's. Hence the three steps of §7.1. That the group is over budget has to be said (E2), and in a very small group it still tells something; the admin page says so.
- The older ways to read everyone's usage (an admin's `GET /ragon/v1/usage`, and the direct read of the account store behind `ragon-admin`) end with W14 and use the audited report.
- **UL-33.** Every time an admin or viewer opens or exports numbers of other people, the primary MUST write a line to the Admin audit (`admin-audit.jsonl`, read with `audit.search`): who, when, which period, which group or person, seen or exported. The numbers themselves are not in the line. Viewers see who, when and which action, not the inputs (ENTERPRISE_AUTH R1).
- **UL-34.** Active hours MUST leave the primary's memory and ledger only as a number per day. Which hours they were is not shown to anyone, and is deleted when the day ends.
- When a person is removed for good, their rows become part of "Former people" of the same group; the totals stay true. Until then they are shown under their name as removed.
- In many companies numbers per person need the agreement of the staff's representatives. The admin page says so in one sentence where budgets are switched on. §13 question 7 asks about a switch that hides people.

## 9. Admin

**Admin → Accounts → Limits:** the cluster default, the groups in their order with their two kinds of budget, the action at the limit, the link to a directory group; per person an own budget. Beside each budget: used today and this month. **Admin → Usage → Rates:** weights, the rate, the list price, the time zone.

| Action | May |
|---|---|
| `node.group.set`, `node.user.limits` with `unitsPerDay`, `unitsPerMonth`; groups also with `eachPerDay`, `eachPerMonth`, `order`. Both accept service accounts, which they refuse today | admin |
| `node.group.link` (new): the directory group of a budget group; `node.group.at-limit` (new): `slow` or `stop` | admin, live human session and second step |
| `node.usage.settings` (new): the cluster default per day and month, weights, rate, list price, zone | admin |
| `node.user.usage` with the columns of §7.2 | admin, viewer |
| `node.user.usage-export` (new) | admin, viewer |

- **UL-35.** A viewer MUST be able to read every report and change nothing.
- `ragon-admin node user usage` prints the same report. FRONTDOOR's cap `K` is not changed by this spec. The `sessions` of a user or group, which never had an effect, is dropped from the file and the page.
- A budget may be up to 10^12 units.

## 10. Not in the first version

| Left out | Why |
|---|---|
| Guaranteed shares ("the research group always gets 30 %") | needs seats held per group on every node, and leaves them idle; the slow lane already protects people under budget |
| Cutting or slowing a running answer | the engine would have to give up a seat in the middle of an answer; the wait is bounded by one request |
| Hardware amortisation and power in the cost | every company calculates it differently; the admin puts the result into the rate |
| Budgets per project, repository or API key | a request does not say its project reliably, and a repository's name in a report would point to content |
| Budgets in money | one rate converts it; two units on the same limit confuse |
| Cheaper hours at night, carrying budget over, buying more | rules on top of a base that nobody has used yet |
| Search, speech, images, embeddings | they have no common unit with tokens |
| Scheduled reports by mail or chat | personal numbers would leave the primary by themselves |
| Group managers who see only their group | a fourth role; E4 names viewers and admins |

## 11. Tests

One test per MUST. Python tests are in `tests/`, `(web)` ones in `ragon-rs/web/tests/`, `(rs)` ones in the crate named, `(ui)` ones in `desktop/ui`. All run with a fake engine and a set clock, without a model.

| Rule | Test |
|---|---|
| UL-1 | `test_usage_ledger.py::test_raw_counts_are_stored_beside_units` |
| UL-2 | `test_usage_ledger.py::test_a_new_weight_applies_only_to_later_requests` |
| UL-3 | `test_usage_counting.py::test_every_route_and_path_is_charged_once` |
| UL-4 | `test_usage_counting.py::test_engine_counts_win_and_estimates_are_marked` |
| UL-5 | `test_usage_counting.py::test_failed_attempts_are_free` |
| UL-6 | `test_usage_counting.py::test_a_moved_session_pays_its_history_as_cached` |
| UL-7 | `test_usage_counting.py::test_bridges_and_night_shift_charge_the_person`; the advisor's case is added when its calls go through the primary (FRONTDOOR item 28) |
| UL-8 | `test_usage_ledger.py::test_past_usage_stays_with_the_old_group` |
| UL-9 | `test_usage_ledger.py::test_a_stuck_disk_delays_no_answer_and_loses_no_count` |
| UL-10 | `test_usage_ledger.py::test_totals_are_loaded_before_the_first_lane_decision` |
| UL-11 | `test_usage_lane.py::test_unreadable_ledger_or_limits_serve_everyone` |
| UL-12 | `test_usage_periods.py::test_resets_follow_the_cluster_zone_over_clock_changes` |
| UL-13 | `test_usage_budgets.py::test_any_used_up_budget_counts_and_a_raise_works_at_once` |
| UL-14 | `test_usage_budgets.py::test_changes_are_audited_with_old_and_new_value` |
| UL-15 | `test_usage_lane.py::test_requests_without_an_account_cannot_escape_a_budget` |
| UL-16 | `test_usage_lane.py::test_slow_lane_waits_behind_everyone_under_budget` |
| UL-17 | `test_usage_lane.py::test_waiting_never_lifts_a_request_out_of_the_slow_lane` |
| UL-18 | `test_usage_lane.py::test_a_free_seat_is_given_to_the_slow_lane_at_once` |
| UL-19 | `test_usage_lane.py::test_slow_lane_leaves_the_typing_seat_free` |
| UL-20 | `test_usage_lane.py::test_a_typed_slow_request_may_wait_thirty_minutes` |
| UL-21 | `test_usage_lane.py::test_a_waiting_request_changes_lane_at_reset_and_raise` |
| UL-22 | `test_usage_lane.py::test_a_primary_without_nodes_orders_by_lane` |
| UL-23 | `test_usage_stop.py::test_stop_answers_each_route_in_its_shape_and_running_answers_finish`; that Codex does not repeat it: (rs) `ragon-rs/tests/usage_stop.rs::terminal_shows_the_reset_and_sends_once` |
| UL-24 | `test_usage_budgets.py::test_old_token_limits_do_nothing_until_confirmed` |
| UL-25 | the gate's answers: `test_usage_client_lane.py::test_the_client_names_the_lane_the_reason_and_the_reset`; the terminal: (rs) `ragon-rs/queue`, `slow_lane_line_names_reason_and_reset`; web, desktop, IDE: (ui) `usage-lane.test.tsx`, "shows the mark, the notice and the place"; bridges: (rs) `ragon-rs/chat` and `ragon-rs/signal`, `one_slow_lane_message_a_day`; Night Shift: `test_usage_client_lane.py::test_the_run_report_names_the_slow_lane` |
| UL-26 | `test_usage_client_lane.py::test_slow_lane_never_reports_a_reached_limit` |
| UL-27 | `test_usage_report.py::test_every_grouping_adds_up_to_the_same_totals` |
| UL-28 | `test_usage_report.py::test_each_day_uses_the_rate_in_force` |
| UL-29 | `test_usage_report.py::test_prices_open_no_connection` |
| UL-30 | `test_usage_report.py::test_csv_names_are_no_formulas` |
| UL-31 | `test_usage_privacy.py::test_planted_content_reaches_no_report_ledger_or_export` |
| UL-32 | `test_usage_privacy.py::test_a_user_reads_only_their_own_numbers` |
| UL-33 | `test_usage_privacy.py::test_each_view_and_export_of_others_is_audited` |
| UL-34 | `test_usage_privacy.py::test_active_hours_are_only_a_number` |
| UL-35 | (web) `usage_viewer.rs::viewer_reads_every_report_and_changes_nothing`; the Python side: `test_usage_report.py::test_viewer_actions_are_reads_only` |
| UL-36 | `test_usage_counting.py::test_only_an_issued_task_token_charges_a_person` |
| UL-37 | `test_usage_budgets.py::test_a_link_follows_the_token_and_never_a_push` |
| UL-38 | `test_usage_counting.py::test_only_listed_paths_reach_the_engine` |
| UL-39 | `test_usage_ledger.py::test_a_restore_brings_budgets_and_ledger_and_shows_the_gap` |

**Before release**, on a real primary with one node: two people, one over budget; both send more than the seats can take; the person under budget never waits behind the other. The primary is restarted in the middle: the totals are the same to within the last two seconds. The sum of the report equals the sum of the engines' own token counters, less what §4.2 leaves free.

## 12. Earlier texts this changes

Changed with this spec: SINGLE_ENDPOINT §2.3, §2.4, §5 (audit lines), row S2.5, §14 item 4, §15 row 1.

To be changed by the work item that ships the behaviour:

| Where | Says now | Becomes | With |
|---|---|---|---|
| FRONTDOOR §1.3, "no per-user limits (§2.4) by a cap" | only the cap `K` | the cap `K` and the budgets of this spec | W7 |
| FRONTDOOR §2.4.3, R24, R25, OP8 | class, person, age | the lane first; the rules hold within a lane | W7 |
| FRONTDOOR R53 | usage counted and shown "without billing" | also a cost at the admin's rate; still no billing | W14 |
| RAGON_ADMIN_UI RQ-29.1, RQ-29.2, A10, T30 | tokens per day; a message at the limit; refuses when unreadable | units per day and month; the slow lane; UL-11 | W6, W9 |
| RAGON_ADMIN_UI RQ-12.1 | counts per user | the columns of §7.2 | W14 |
| AUTH §9 usage | "Usage is never exported" | never sent anywhere by Ragon; an admin or viewer may download it | W14 |
| AUTH §5.9 and §19 | headers say 0 %; limits in 3.0 | real numbers; limits in 0.9.13 | W10 |
| ENTERPRISE_AUTH, quota groups stay local; R11 there | no link to the directory; only role values are stored | a budget group may be linked; the values of linked groups are stored too | W17 |
| ENTERPRISE_AUTH, the viewer's list of allowed actions | `node.user.usage` only | also `node.user.usage-export` (question 8) | W15 |
| GAS_PRICE §4.2 to §4.4, §13 Q5 (proposed) | windows of 5 hours and 7 days, refusal at zero, cached tokens free | the periods, the lane and the weights of this spec; the price multiplies the units | when it is built |
| RAGON_ADMIN_UI RQ-60.1 | groups used for limits, placement and usage totals | also the budget group, by order or link | W6 |
| RAGON_ADMIN_UI RQ-18.2 | a restore brings accounts and settings | also the ledger and the budgets | W16 |
| RAGON_ADMIN_REST_API, the rows of `node.user.limits`, `node.group.set`, `node.user.usage` | `sessions`, `tokensPerDay` up to 10^8 | the inputs and columns of §9, up to 10^12, and the new actions | W6, W14 |
| RAGON_CLAUDE_API §7 and CL-47 | no limits by default; usage per key | a budget answers `/v1/messages` too; the counts per key stay a display and limit nothing | W9 |
| RAGON_DESKTOP and RAGON_DESKTOP_PARITY, `account/rateLimits/updated` | always empty, ignored | carries the budgets and is shown | W12 |
| SINGLE_ENDPOINT §2.3, "Interactive and batch" | batch by service account or job header | FRONTDOOR's class (`k(r)`) decides, as built | W19 |
| RAGON_REMOTE_SESSIONS RS-2, RAGON_CLAUDE "usage limits" | no quota | see this spec | W19 |
| docs/index.md, "there is no quota and no bill" | true for everyone | true unless the admin sets a budget | W19 |

The daily budget of a chat repository (`[chat_repos] tokens_per_day`) stays: it is a safety stop for one chat and counts raw tokens.

## 13. Open questions for the owner

The text above uses the defaults.

| # | Question | Recommended default |
|---|---|---|
| 1 | When does a day start: in one time zone for the cluster, or at midnight UTC as Admin's counters do today? | The cluster's zone. At UTC a team in California would get its new budget in the middle of the afternoon |
| 2 | Are the weights 1 (new), 0.1 (cached) and 5 (written) right as a start? | Yes, until W18 has measured them |
| 3 | On a full cluster the slow lane can stand still, and a request gives up after 30 minutes. Should it get a small guaranteed share instead? | No, as ruled: behind everyone under budget. Look at real waits after one release |
| 4 | A person is in several directory groups. Which one pays? | One: the first in the admin's order. Then the shares add up |
| 5 | A group is set to "stop" and one member uses up only their own budget. Stop or slow lane? | Stop: the switch holds for the group's members, whichever budget is used up |
| 6 | Which cloud price is the saving compared with? | The same open model at a public host, where one lists a price, because it is the honest comparison; the admin may choose another |
| 7 | Should an admin be able to switch off numbers per person and show groups only, for companies where staff representatives demand it? | Not in 0.9.13; the next release. The audit of views is in the first version |
| 8 | May a viewer download the CSV, or only read? The file leaves Ragon. | Yes, audited. E4 gives viewers everything, and the file holds counts only. The spec for roles (question 8 there) proposes "only read" for the **audit** export, which holds more than counts; the two are best decided together |

## 14. Decisions

| # | Decision | By | Where |
|---|---|---|---|
| E1 to E4 | the rulings | owner, 2026-12-24 | §1 |
| D1 | Count new, cached and written tokens apart; budgets in units | this spec | §3 |
| D2 | The primary's gate counts; one ledger, apart from the routing log and from telemetry | this spec | §4.1, §4.4 |
| D3 | Faults of the cluster cost the person nothing | this spec | §4.2 |
| D4 | The lane stands before the class in the queue | from E2 | §5.2 |
| D5 | The slow lane waits up to 30 minutes and leaves the typing seat free | this spec | §5.2 |
| D6 | A fault in the counting serves everyone | from E2 | UL-11 |
| D7 | A group budget is shared; "each member" is a separate number | from E1 | §5.1 |
| D8 | No budget is set after the upgrade; old numbers need a confirmation | this spec | §5.1 |
| D9 | Without an account: slow lane, or refused where a group stops | this spec | §5.4 |
| D10 | Prices are never fetched | this spec | §7.2 |
| D11 | Views of other people's numbers are audited | from E4 | §8 |
| D12 | The shared budget is shown to members in three steps, not as a number | this spec | UL-32 |
| D13 | Services charge a person only with a token issued for the task | this spec | UL-36 |
| D14 | A link follows the token, never a push; links and stops need the second step | from ENTERPRISE_AUTH D1, R9 | UL-14, UL-37 |

## 15. Work breakdown

Each row is one issue. Days are for one engineer including tests, without review.

| Row | What | Days | Needs | Done when |
|---|---|---|---|---|
| W1 | The budget file, version 2: day and month, shared and each-member numbers, order, action at the limit; the settings (default, weights, zone); both staged where the gate can read them; resets; the upgrade | 3 | – | UL-12, UL-24 green |
| W2 | One meter on every HTTP route and path, with cached tokens, estimates and moved sessions; the closed list of paths | 3 | – | UL-3 (HTTP), UL-4 to UL-6, UL-38 green |
| W3 | The ledger, sessions and active hours; restart. Closes #2247 | 3 | W1, W2 | UL-1, UL-2, UL-8 to UL-10, UL-34 green; Admin's present usage page reads the ledger |
| W4 | The WebSocket: each `response.create` metered and admitted | 2 | W2 | UL-3 green |
| W5 | Task tokens for Night Shift and automations, the pool, service accounts in limits and groups | 3 | W3 | UL-7, UL-36 green |
| W6 | Budgets in Admin's backend: which ones apply, the actions of §9, their catalogue, policy and REST pages, audit, second step | 3 | W1, W3 | UL-13, UL-14 green |
| W7 | The lane in the queue: order, seats, look-up, resets | 3 | W3, W6 | UL-11, UL-16 to UL-19, UL-21 green; FRONTDOOR's placement tests unchanged and green with no budget set |
| W8 | Every request through the queue, also with no nodes; the 30 minutes; the place with its lane. Closes #2249 with W6 | 2 | W4, W7 | UL-20 (primary), UL-22 green |
| W9 | The hard stop on every route; requests without an account | 2 | W8 | UL-15, UL-23 green |
| W10 | The terminal: headers, the checked usage answer, `/ragon/v1/queue`, status line, notices, the longer wait. First step: the pinned client at 100 % | 3 | W8 | UL-20, UL-25 (terminal), UL-26 green |
| W11 | One's own usage: the route, `ragon usage`, the page in web and desktop | 2 | W3, W6 | UL-32 green |
| W12 | Web, desktop, IDE, bridges, Night Shift report: mark, notices, place, in every language | 3 | W10 | UL-25 (all clients) green |
| W13 | Admin: the Limits page and the settings | 3 | W6 | the page sets each budget and shows its use; keyboard and narrow screen checked |
| W14 | The report: groupings, shares, page and `ragon-admin`; audit of views; the viewer in the web and Python checks; the older reads end | 3 | W3, W6; the role of #2233 | UL-27 (tokens, units), UL-31, UL-33, UL-35 green |
| W15 | Rates, list price, saving, CSV | 2 | W14 | UL-27 to UL-30 green |
| W16 | Backup and restore of ledger, budgets and settings; the gap in the report | 2 | W3, W14 | UL-39 green |
| W17 | Groups linked to the directory, with their part of the Limits page | 3 | W6, W13, #2232, #2233 | UL-37 green; moving a person at the test provider changes their budget group at the next re-check |
| W18 | Measure the seat time of new, cached and written tokens on each hardware tier | 2, on machines | – | a table in the report of the job; a proposal if a weight is wrong by more than a factor of two |
| W19 | The run on a real primary and node (§11), the user and admin pages of the docs, the remaining rows of §12 | 3 | all above | the three checks of §11 pass; the docs tests pass |

50 days in all. W1 and W2 can start side by side; W3, W6, W7 and W8 follow in that order and are the critical path (14 days with W1). W5 and W10 to W17 can then run beside each other. The first useful state is reports without limits: W1 to W3, W6, W14 and W15. If the release is short of time, W17 can follow later (groups entered by hand work without it), and W18 can run at any time. W5 cannot be left out: without it Night Shift is a way around every budget.
