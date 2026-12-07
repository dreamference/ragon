# 0.9.11: engineering, QA and release plan

**Status:** proposed 2026-12-07. 0.9.11 has no date: it ships when every gate in §4.1 is green. The owner's answers of 2026-12-07 are in §0; every open point carries "DEFAULT, question Qn" (the 0.9.11 owner questions) and is planned with that default until the owner answers.
**Feature specs:** [DESK_WORK](./DREAMFERENCE_RAGON_DESK_WORK.md), [IDE_EXTENSION](./DREAMFERENCE_RAGON_IDE_EXTENSION.md), [BROWSER_USE](./DREAMFERENCE_RAGON_BROWSER_USE.md), [AUTOMATIONS](./DREAMFERENCE_RAGON_AUTOMATIONS.md), [REMOTE_SESSIONS](./DREAMFERENCE_RAGON_REMOTE_SESSIONS.md) §14, [MESSENGERS_KAKAO_WECHAT](./DREAMFERENCE_RAGON_MESSENGERS_KAKAO_WECHAT.md) §16, [NODE_SIDECARS](./DREAMFERENCE_RAGON_NODE_SIDECARS.md), [RTX_NODES](./DREAMFERENCE_RAGON_RTX_NODES.md), [MAC_NODE](./DREAMFERENCE_MAC_NODE.md), [PLATFORM_QUALITY](./DREAMFERENCE_PLATFORM_QUALITY.md).

---

## 0. Decisions

### 0.1 The owner's answers for 0.9.11 (2026-12-07)

| # | Decision |
|---|---|
| Q1 | **No date: 0.9.11 ships when ready.** |
| Q2 | **Scope:** desk work, the IDE extension, browser use and scheduled automations (2026-11-28), plus remote sessions, the KakaoTalk and WeChat bridges, and sidecars on Windows and Mac nodes; plus **nodes with NVIDIA RTX GPUs** (Windows first, Linux in the same release, RTX-a to RTX-g). |
| Q3 | **If a feature is late, the date moves; every feature stays.** A late platform never ships after the rest: everything waits (owner answer Q95). |
| New scope, 2026-12-07 | **An advisor node:** a dedicated second DGX Spark running a larger model read from SSD advises the main model during hard steps and gives a verdict on finished work, on by default when one exists (ADVISOR_NODE). **The web UI on the public internet** like a hosted chat site, chat and work, through the user's relay box, password sign-in (PUBLIC_WEB). **The bot in groups on every messenger**, answering when tagged (MESSENGER_GROUPS). **The Google Cloud card** as a second Linux RTX card class (RTX_NODES §2). **A shared KakaoTalk relay** run by the project, opt-in (MESSENGERS_KAKAO_WECHAT §16.5). |
| Q84 | **Codex moves to the newest upstream release at the start of 0.9.11**; every patch is reviewed again (§2.1 step 0). |
| Q83 | **One patch-cap budget for the release**, spent and reported by the release lead, each spend a DECISIONS line (§2.6). |
| Q99 | **A 0.9.12 follows for what is left out; 1.0 does not follow directly.** |
| Q4 | **Mac speed: 0.95x of Splash (the fastest competing Mac server, as `docs/nodes/mac.md` names it) already in 0.9.11.** |
| Mac depth | **Deeper work on the Mac is a named goal of 0.9.11** (2026-12-06): the ports of Splash's open-source code (Apache-2.0, with attribution), the profiling programme, and the Mac items moved from 0.9.10 (image input on the Mac). |
| Scope adds | Answers of 2026-12-07 that grow features: the JetBrains plugin, the browser extension for browsers that cannot be attached (Firefox, Safari), all remote editors including dev containers, sending a produced file through the user's connector, browser use in unattended runs (read-only, clean browser), and a node session using the client's own browser. Each is a row in its feature spec. |

### 0.2 Rules carried over

- Nothing that changes 0.9.10's behaviour or docs lands before the 0.9.10 tag; rows a 0.9.10 user could see stay as open pull requests until then (2026-12-06).
- Engine rows run on the strongest model only, and every output-changing engine change is followed by a quality night (engine rules).
- Every row passes an independent review before landing; rows touching auth, the sandbox, the browser policy, file deletion or network egress get the hard security review; then the reviewed head enters the land queue, which runs the full suite.
- Messenger bridge rows: Ragon rows first, the cheapest model for the rest, the strongest model reviewing pairing and auth (2026-11-27).
- Release branch for the release, main never freezes; one full benchmark night on the last candidate; person steps automated before the release, the owner's own check after (2026-11-29).
- A quality regression beyond the spread is reported to the owner, never an automatic hold (Q126 of 2026-11-10).
- Same quality, not same results, on every platform (PLATFORM_QUALITY).

---

## 1. Scope and state

State on 2026-12-07 morning, from the 0.9.11 tracking table and `main`.

| Feature | Spec | Rows landed | Accepted, held for the 0.9.10 tag | Open or not started | Owner holds |
|---|---|---|---|---|---|
| Scheduled automations | AUTOMATIONS | 8 | 6 pull requests plus the unified stack | P11b live-node half, P12, P13 (after the tag), P14 | P14's patch (from the release budget, §2.6) |
| IDE extension | IDE_EXTENSION | 7 | 6 pull requests | I9 (node sessions, after remote sessions); new: JetBrains, dev containers, Marketplace publishing | none |
| Desk work | DESK_WORK | 9 | 2 pull requests | P1.1 to P1.4, P3.2, P4.1g, P0.1 and P6.3 (GPU), P7.1; new: sending files through a connector, Windows | none |
| Browser use | BROWSER_USE | 10 | 8 pull requests | BU12, BU13, BU34 running; BU21 to BU38 after them; BU4, BU36 (GPU); new: extension route, unattended read-only, the reverse channel | BU20's patch (owner answer Q28 of 2026-12-07) |
| Remote sessions | REMOTE_SESSIONS §14 | front door, two patches | – | RS0 to RS15 | none |
| KakaoTalk and WeChat | MESSENGERS_KAKAO_WECHAT §16 | – | – | KW0 to KW15 | the test accounts, after the owner is back on 12-17 (owner answer Q55 of 2026-12-07) |
| Sidecars on Windows and Mac nodes | NODE_SIDECARS | – | – | SC1 to SC15 | none |
| RTX nodes | RTX_NODES | – | – | RTX1 to RTX19 | the gate boxes and the Google Cloud access (RTX_NODES §10) |
| Advisor node | ADVISOR_NODE | – | – | all rows | the advisor box (the owner names which DGX Spark) |
| Public web UI | PUBLIC_WEB | – | – | all rows | the project's domain and its hosting |
| Bots in groups | MESSENGER_GROUPS | – | – | all rows | none |
| Mac depth | MAC_NODE, the engine repository's rows | – | – | the ports, profiling, image input | none |

---

## 2. Engineering

### 2.1 Order

0. **The Codex bump first** (owner answer Q84 of 2026-12-07), starting the day after the 0.9.10 tag like every change 0.9.10 users could see: the bump lands before the held pull requests, each held pull request is then rebased onto the bumped tree and re-tested before it lands (step 2). The submodule moves to the newest upstream release, every patch in `codex-patches/` is rebased and reviewed again by the strongest model, the egress audit and Codex's own tests run on the new tree, and the patch sizes are measured again before any 0.9.11 patch spends from the budget (§2.6). Rows that add patches wait for it.
1. **Now, before the 0.9.10 tag.** Rows that no 0.9.10 user can see land (case A); the rest are built, reviewed and held as pull requests (case B). Engine rows for RTX (RTX1, RTX2) and the toolchain probe start: they touch no 0.9.10 path. Mac depth rows run on the engine's own branches.
2. **The day after the tag: the held pull requests land** in dependency order, one by one through the land queue (owner answer Q86 of 2026-12-07).
3. **Then the streams run in parallel, up to eight row jobs at once** (DEFAULT, question Q82). When two rows compete for a slot, the owner's 2026-11-28 order decides among the four first features (automations, IDE extension, desk work, browser use), and rows on the critical path (§2.3) go before the rest.

### 2.2 Dependencies between features

| Row | Waits for | Why |
|---|---|---|
| IDE I9 (node sessions) | REMOTE_SESSIONS RS1, RS2 | attach through the primary |
| BROWSER_USE reverse channel, REMOTE_SESSIONS RS11 | RS2 and the browser attach rows (BU12, BU13) | the client's browser reached from a node session |
| Automations that run on a node | RS1 | each automation asks the user where it runs; a node run is placed by the primary (owner answer Q34 of 2026-12-07, corrected) |
| NODE_SIDECARS SC6 (macOS search runtime) | DESK_WORK P1.1 | the packed Python runtime (coordinator default, owner may veto, question Q62) |
| REMOTE_SESSIONS RS14, NODE_SIDECARS SC14 | RTX_NODES RTX13 | the RTX gate box |
| BU20, AUTOMATIONS P14, REMOTE_SESSIONS RS5 and every new patch | the Codex bump (§2.1 step 0), then the release budget | §2.6 |
| KW0 and every live messenger check | the owner's test accounts | after 12-17 (owner answer Q55); stand-ins until then |
| PUBLIC_WEB, the phone page from the internet (RS16), the shared relay (KW14) | the relay box route and one shared security review | internet-facing |
| ADVISOR_NODE's measurement | the advisor box | a dedicated DGX Spark |
| RTX8 onwards | the gate boxes | RTX_NODES §10 |

### 2.3 Critical paths

- **RTX:** the purchase of the Windows RTX 5090 box and the Arm laptop (owner, RTX-b), then RTX8, RTX14, RTX15. The 5090 work waits for its box, nothing is rented (owner answer Q81 of 2026-12-07); CUDA work that needs no 5090 starts now on the Google Cloud machine paid from the owner's cloud credit (RTX_NODES §10 step 4).
- **Remote sessions:** RS1, RS2, RS11, RS12, RS13 (about 70 agent-days in all).
- **The JetBrains plugin:** about 11 agent-days, added by the owner on 2026-12-07.
- **Mac 0.95x:** box time for the ports and their quality nights decides it, not agents (§3.3).

### 2.4 Who does what

Box classes are described, not named, in this document; the coordinator's planner maps them to machines.

| Stream | Box class | Model class |
|---|---|---|
| Engine (RTX, Mac depth, any output-changing change) | DGX Spark lane boxes by day (08:00 to 20:00 UTC), the Mac gate and build boxes, the Google Cloud machine, then the RTX gate boxes | strongest only (DEFAULT, question Q87) |
| Security-relevant rows (auth, pairing, sandbox, browser policy, deletion, egress, patches) | none or the feature's box | strongest, or a mid model with a strongest review |
| Feature rows (desk, IDE, automations, browser, remote sessions) | the Linux build host for Rust builds and tests; the Windows and Mac boxes for their rows; never the planning host for builds | mid |
| Messenger bridges | the DGX Spark primary of the test fleet, the relay box | Ragon rows, then the cheapest model |
| Docs, site, release notes | none | cheapest |
| Quality nights and soaks | the night boxes 20:00 to 08:00 UTC; the Windows, Mac and RTX boxes for their own platforms | – |

### 2.5 Size

Agent-days, estimates: automations remainder about 8, IDE remainder plus JetBrains and dev containers about 20, desk remainder plus Windows and sending about 15, browser remainder plus the extension route and unattended about 30, remote sessions about 70, the bridges about 39.5 (WeCom and the shared relay included), sidecars about 26.5, RTX about 40, remote sessions' internet route 1.5 more, the advisor node, the public web UI and bots in groups as their specs size them, Mac depth set by the engine plan. About 255 agent-days in all before the three new specs and Mac depth; with eight row jobs at once, about six weeks of agent time if the boxes keep up. Box time (quality nights, soaks, the RTX boxes' arrival) is the likelier limit.

### 2.6 The patch-cap budget (owner answer Q83 of 2026-12-07)

The patch series is capped at 129,700 bytes on main today (`test_the_patches_stay_small`). The owner ruled on 2026-12-07 that BU15 raises that cap by its own 14,340 bytes, to 144,040 bytes; that raise is separate from the new budget below. The release lead proposes one budget for 0.9.11 of **15,000 bytes** on top of the size the Codex bump leaves (§2.1 step 0), about 12 % of today's cap. Known spends: BU20 (browser approvals), AUTOMATIONS P14, REMOTE_SESSIONS RS5's re-points, and the remote-session patches still to come. Each spend is a DECISIONS line with its bytes and what remains; the lead reports the balance in each weekly report; a spend past the budget goes to the owner first. The test's cap is raised once per spend, never ahead of it.

---

## 3. QA

### 3.1 Test rows per platform

A row is "client" when it runs where the user sits, "node" when it runs on the serving machine.

| Feature | Linux client | macOS client | Windows client (x64, Arm) | DGX Spark node | Linux AMD node | Windows AMD node | Windows RTX node | Linux RTX node | macOS node |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Desk work | yes | yes | yes (owner answer) | via sessions | via sessions | via sessions | via sessions | via sessions | via sessions |
| IDE extension (VS Code, VSCodium, Cursor; JetBrains) | yes | yes | yes | – | – | – | – | – | – |
| Browser use | yes | yes (without confinement, said in the docs) | yes (DEFAULT, question Q30) | clean browser | clean browser | clean browser | clean browser | clean browser | clean browser |
| Automations | yes | yes | yes | yes | yes | yes (owner answer Q42 of 2026-12-07) | yes | yes | yes |
| Remote sessions | client | client | client | host and primary | host and primary | host | host | host | host |
| KakaoTalk, WeChat | – | – | – | primary | primary | – | – | – | – |
| Sidecars | – | – | – | today | today | new | new | today | new |
| RTX engine | – | – | – | – | – | – | new | new | – |

Every "yes" or "new" cell is one test row in the gate run of §3.8, on that platform's gate box, with a report. owner answer Q88 of 2026-12-07: node features gate on DGX Spark, Linux AMD, Windows AMD, macOS, Windows RTX and Linux RTX; client features on Linux, macOS and Windows clients (about 40 test rows).

### 3.2 Quality nights

- One full benchmark night on the last candidate (2026-11-29 rule), on every engine platform: DGX Spark, Linux AMD, Windows AMD, macOS, Windows RTX, Linux RTX (owner answer Q89 of 2026-12-07).
- A quality night after every output-changing engine change (engine rules), including each Mac port and the RTX 32 GB tier's packing.
- The judgement: PLATFORM_QUALITY's rule, no loss of 3 points or more with p < 0.05 pooled; a loss beyond the spread is reported to the owner.

### 3.3 Speed bars

| Platform | Bar in 0.9.11 |
|---|---|
| macOS | **0.95x of Splash** on the same Mac Studio (owner Q4), measured on decode and prompt reading with the same prompts, best of 3 (DEFAULT, question Q94) |
| DGX Spark, Linux AMD, Windows AMD | no regression against 0.9.10 beyond the spread |
| Windows RTX, Linux RTX, the Arm laptop | measured and published, no bar (owner answer Q75 of 2026-12-07) |

### 3.4 Soaks

- Eight hours per node platform under the agent-long load, zero failures (owner answer Q90 of 2026-12-07).
- A remote-session soak: eight clients on one node for four hours (owner answer Q92 of 2026-12-07).

### 3.5 Feature quality sets

- Desk work: the 60-task set, at least 70 % (D7), the judge calibrated once by the owner on 15 tasks (owner answer).
- Browser use: its quality set and the injection suite; below its bar the date moves (owner answer Q29 of 2026-12-07).
- IDE extension and automations: their conformance suites against upstream's behaviour.
- New tasks each release: DEFAULT, question Q91.

### 3.6 The egress audit

Every new path is a named exception with a test: browser (both browsers, unattended read-only), the bridges, remote sessions (relay, cloud, the reverse channel), the sidecars on Windows and macOS, the RTX nodes, the public web UI's route through the relay box, the shared KakaoTalk relay, the advisor box's channel and the bots in groups (DEFAULT, question Q93).

### 3.7 Person steps

Automated before the release by screen tests and test bots; the owner checks after the release (2026-11-29 rule). Two exceptions need the owner before the release: the live messenger run in Korea and China (KW13) and the one-hour calibration of the desk judge.

### 3.8 The release gate

| # | Gate | Pass |
|---|---|---|
| RG-1 | Every feature's own gate on every platform in its table (§3.1) | each report green |
| RG-2 | Quality nights (§3.2) | no loss by the rule on any engine platform |
| RG-3 | Speed (§3.3) | the Mac at 0.95x or better; no regression elsewhere |
| RG-4 | Soaks (§3.4) | zero failures |
| RG-5 | Feature quality sets (§3.5) | desk at 70 % or more; browser at its bar |
| RG-6 | Egress audit, every new path (§3.6) | exit 0 |
| RG-7 | The full test suite on the release branch, and Codex's own tests on the patched tree | green |
| RG-8 | Hard security reviews of every row that needed one | findings fixed or ruled out in writing |
| RG-9 | Upgrade from 0.9.10 on every node platform, and a mixed fleet during the upgrade (owner answer Q96 of 2026-12-07) | nodes update and roll back on a forced failure; the mixed fleet serves |
| RG-10 | Docs and site (§4.3) | built; every new feature documented |

---

## 4. Release

### 4.1 Ready when

All of RG-1 to RG-10 are green on one candidate. There is no date (owner Q1). A platform whose gate box has not arrived holds the release (owner Q3; owner answer Q95 of 2026-12-07).

### 4.2 The order of steps

1. The release branch is cut from `main` when the last feature's rows have landed; `main` keeps moving.
2. Nightly automatic candidates from the release branch; each runs the gate rows that need no person.
3. When a candidate is green on RG-1 and RG-4 to RG-8: the final benchmark night on every engine platform (RG-2, RG-3).
4. The release notes: what is new per feature, the measured speeds of every platform in the benchmark table, plainly (DEFAULT, question Q98), the platform labels.
5. The owner's word to publish (as for every release so far).
6. Publish; pre-releases before it as for earlier releases.
7. The fleet updates to the release; the post-release person check by the owner; problems become a patch release.

### 4.3 Docs and site rows

| Row | What | Model |
|---|---|---|
| DOC-1 | User docs for each feature, written with the feature (DEFAULT, question Q97) | cheapest |
| DOC-2 | The platforms page: Windows RTX, Linux RTX, the Arm laptop, sidecars on Windows and macOS nodes | cheapest |
| DOC-3 | The fit card: the RTX 5090 tier and the Arm laptop | cheapest |
| DOC-4 | The site in all its languages on the release day: the new features and platforms | cheapest, with the translation check of the site |
| DOC-5 | The release notes and the benchmark table | mid |

No host name, address or person in any of them; the public text says "DGX Spark".

### 4.4 If a feature is late

The date moves; no feature leaves 0.9.11 (owner Q3). The coordinator reports the slowest gate each week with its estimate, and asks the owner only when an estimate changes by more than a week or a gate box is missing. A 0.9.12 follows for what is left out, and 1.0 does not follow directly (owner answer Q99 of 2026-12-07).

### 4.5 The owner's steps

1. Choose and buy the Windows RTX 5090 gate box and the Arm laptop from the coordinator's shortlist (RTX-b, RTX-e); enrol each with the ssh script.
2. Register the KakaoTalk and WeChat test accounts after 12-17 (MESSENGERS_KAKAO_WECHAT §10; owner answer Q55 of 2026-12-07).
2a. (Beside step 1's purchases, RTX-b and RTX-e.) Give the fleet access to the Google Cloud account and its included credit (RTX_NODES §10 step 4).
2b. Name which DGX Spark becomes the advisor box (ADVISOR_NODE).
2c. The project's domain and its hosting for the public web UI's free names (PUBLIC_WEB) and for the shared KakaoTalk relay (MESSENGERS_KAKAO_WECHAT §16.5, SR-7), with who operates them.
3. Open VSX: the namespace step; the VS Code Marketplace: move the publisher to the project account (owner answer).
4. The browser extension store listings for Firefox and Safari (owner answer).
5. JetBrains: the marketplace vendor's verification (IDE_EXTENSION §11).
6. One hour to grade 15 desk tasks for the judge's calibration.
7. The live messenger run in Korea and China before the release.
8. The word to publish.

---

## 5. Open points (each with its default)

| Question | Default |
|---|---|
| Q28 BU20 patch | ANSWERED: allowed, its bytes from the release budget |
| Q29 browser below its bar | ANSWERED: The date moves |
| Q30 browser on Windows clients | Tested on Windows x64 and the Arm laptop |
| Q34 where automations run | ANSWERED (corrected): asked of the user at creation |
| Q42 automations on Mac and Windows nodes | ANSWERED: Yes |
| Q55 messenger test accounts | ANSWERED: after 12-17 |
| Q62 macOS search runtime | Coordinator default (owner may veto): The packed runtime of desk work |
| Q75 RTX speed | ANSWERED: measured and published; the 1.0 bar from the first measurement |
| Q81 RTX engine before the box | ANSWERED: the 5090 work waits; the Google Cloud card starts now |
| Q82 row jobs at once | Up to eight |
| Q83 patch-cap raises | ANSWERED: one release budget (§2.6) |
| Q84 Codex release | ANSWERED: the newest upstream release at the start |
| Q86 held pull requests | ANSWERED: One by one, from the day after the tag |
| Q87 Mac depth rows | Engine rules |
| Q88 platforms per feature | ANSWERED: Node features on DGX Spark, Linux AMD, Windows AMD, macOS, Windows RTX and Linux RTX; client features on Linux, macOS and Windows clients |
| Q89 benchmark nights | ANSWERED: Every engine platform |
| Q90 soak | ANSWERED: 8 hours |
| Q91 new quality tasks | Ten per release, approved by the owner |
| Q92 remote-session soak | ANSWERED: Eight clients, four hours |
| Q93 egress audit | Every new path |
| Q94 Mac speed method | Same Mac Studio, decode and prompt reading, best of 3 |
| Q95 a late platform | ANSWERED: Holds the release |
| Q96 mixed fleet | ANSWERED: Must work |
| Q97 docs | With each feature |
| Q98 speeds in the notes | Every platform |
| Q99 after 0.9.11 | ANSWERED: a 0.9.12 first; 1.0 does not follow directly |
