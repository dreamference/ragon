# 0.9.11: engineering, QA and release plan

**Status:** proposed 2026-12-07. 0.9.11 has no date: it ships when every gate in §4.1 is green; §2.5 estimates the earliest realistic ready date. The owner's answers of 2026-12-07 (up to the round that ended at 09:46Z) are in §0 and folded into every 0.9.11 spec. Questions the round left without an answer carry the lead's default, labelled as such, which the owner may veto (§5).
**Feature specs:** [DESK_WORK](./DREAMFERENCE_RAGON_DESK_WORK.md), [IDE_EXTENSION](./DREAMFERENCE_RAGON_IDE_EXTENSION.md), [BROWSER_USE](./DREAMFERENCE_RAGON_BROWSER_USE.md), [AUTOMATIONS](./DREAMFERENCE_RAGON_AUTOMATIONS.md), [REMOTE_SESSIONS](./DREAMFERENCE_RAGON_REMOTE_SESSIONS.md) §14, [MESSENGERS_KAKAO_WECHAT](./DREAMFERENCE_RAGON_MESSENGERS_KAKAO_WECHAT.md) §16, [NODE_SIDECARS](./DREAMFERENCE_RAGON_NODE_SIDECARS.md), [RTX_NODES](./DREAMFERENCE_RAGON_RTX_NODES.md), [MAC_NODE](./DREAMFERENCE_MAC_NODE.md), [PLATFORM_QUALITY](./DREAMFERENCE_PLATFORM_QUALITY.md). New on 2026-12-07: [ADVISOR_NODE](./DREAMFERENCE_RAGON_ADVISOR_NODE.md), [PUBLIC_WEB](./DREAMFERENCE_RAGON_PUBLIC_WEB.md), [MESSENGER_GROUPS](./DREAMFERENCE_RAGON_MESSENGER_GROUPS.md).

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
| Q99 | **A 0.9.12 follows for what is left out; 1.0 does not follow directly.** On 2026-12-07 the owner placed 1.0 after 0.9.11 and 0.9.12, in spring 2027; on 2026-12-08: 0.9.11 is one release, not split, about March 2027. |
| Q4 | **Mac speed: 0.95x of Splash (the fastest competing Mac server, as `docs/nodes/mac.md` names it) already in 0.9.11.** |
| Mac depth | **Deeper work on the Mac is a named goal of 0.9.11** (2026-12-06): the ports of Splash's open-source code (Apache-2.0, with attribution), the profiling programme, and the Mac items moved from 0.9.10 (image input on the Mac). |
| Later answers, 2026-12-07 | **Risks taken knowingly (§4.6):** the public web UI on every node platform with password-only sign-in and nothing refused from the internet (Q113, Q114, W0.5), an expired certificate that keeps serving (Q110), the shared KakaoTalk relay that reads message text in transit (Q123), Signal groups through the owner's own account (Q121). **The advisor:** the owner names the candidates, the first row measures three models read from SSD, the most-used weights stay cached in memory, both consult kinds in Night Shift and automations (Q101, Q105). **The Google Cloud card** is the RTX PRO 6000 of a G4 machine (Q122); Linux RTX is tested on Ubuntu 24.04 and 26.04 (Q100); the release notes carry every platform's measured speeds (Q98). **New rows:** the Admin UI takes the desktop app's style; test coverage is tracked with a ratchet; engine leaks are tracked with a soak slope gate. **Project services** (the free web-UI names, the shared relay) run on the owner's existing relay box as separate units with their own user and ports. |
| New scope, 2026-12-08 | **Claude API support (CLAUDE_API):** the tagline "Frontier AI on hardware you own. Fully compatible with Claude and OpenAI." is published, and 0.9.11 makes it true: a node serves Claude's API beside the OpenAI routes, `ragon claude` starts Claude Code pointed at the node, Ragon's agent takes over Claude Code's files, and the OpenAI half (the SDKs, the upstream Codex CLI, Cline, Continue, OpenHands, the embeddings and audio routes) is gated too, with a public conformance table (owner answers C-1 to C-15 of 2026-12-08). Its gate is RG-11 (§3.8). |
| Rulings of 2026-12-08 | **Benchmarks:** the headline number is three attempts with the automatic pick, the single attempt beside it; SimpleQA Verified (the 1,000-question version) runs in 0.9.11 through the Ask surface, graded by the served model with the benchmark's official grading prompt, a worker model checking a sample and the agreement reported, the answers stored locally with checksums, runs offline, gradings cached; GAIA joins 1.0; the second coding benchmark is Terminal-Bench 2.1, then DeepSWE once its task images are rebuilt for arm64. **UI rows** first from the rival study: start-failure fix buttons (R3), a context ring in the composer (R5), a live per-request view (R4). **Advisor:** DeepSeek-V4-Pro-0813, GLM-5.2 and Kimi K3 measured one at a time, each model's gain reported as judge, verdict and hint (ADVISOR_NODE A17 to A20); a fleet DGX Spark is the advisor box for now, a further one decided after the measurements (C-19). **RTX:** Linux RTX by a dual boot of the 5090 desktop; the 5090 desktop is not bought yet (C-20), only the Google Cloud machine moves. **Hardware:** the owner wants the 5090 desktop, an Arm laptop on NVIDIA's Windows chip (128 GB if it exists), a further DGX Spark and a fifth Mac with 64 GB or more; offers first, each purchase on the owner's word. **Images:** macOS and AMD image input ship with 0.9.11 (C-14). **Mac (0.9.10 rulings that 0.9.11 builds on):** the start reserve equals the request reserve, 32 GB Macs start with a clear warning, a 64 GB Mac serves two conversations by default (FIT_CARD). **Engine leak runs** on the test boxes start after 0.9.10 ships and displace no release night. **Wording:** "OpenAI Codex fork" replaces "open-source coding agent" everywhere (its own job). **Work routing:** once a node serves Claude's API, cheap rows (docs, tests, translations, small reviews) go to Ragon through Claude Code on a fleet DGX Spark (C-18), which leaves the test fleet while it serves those sessions, engine and security rows stay on the strongest cloud models, quality checked row by row; tokens a node produces count as Ragon tokens whatever client asked (C-16 to C-18). 0.9.10 ships as soon as its gates pass. |
| Scope adds | Answers of 2026-12-07 that grow features: the JetBrains plugin, the browser extension for browsers that cannot be attached (Firefox, Safari), all remote editors including dev containers, sending a produced file through the user's connector, browser use in unattended runs (read-only, clean browser), and a node session using the client's own browser. Each is a row in its feature spec. |

### 0.2 Rules carried over

- Nothing that changes 0.9.10's behaviour or docs lands before the 0.9.10 tag; rows a 0.9.10 user could see stay as open pull requests until then (2026-12-06).
- Engine rows run on the strongest model only, and every output-changing engine change is followed by a quality night (engine rules).
- Every row passes an independent review before landing; rows touching auth, the sandbox, the browser policy, file deletion or network egress get the hard security review; then the reviewed head enters the land queue, which runs the full suite.
- Messenger bridge rows: Ragon rows first, the cheapest model for the rest, the strongest model reviewing pairing and auth (2026-11-27).
- Release branch for the release, main never freezes; one full benchmark night on the last candidate; person steps automated before the release, the owner's own check after (2026-11-29).
- A quality regression beyond the spread is reported to the owner, never an automatic hold (the coordinator's question Q126 of 2026-11-10, not this release's Q126).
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
| Remote sessions | REMOTE_SESSIONS §14 | front door, two patches | – | RS0 to RS16 | none |
| KakaoTalk and WeChat | MESSENGERS_KAKAO_WECHAT §16 | – | – | KW0 to KW15 | the test accounts, after the owner is back on 12-17 (owner answer Q55 of 2026-12-07) |
| Sidecars on Windows and Mac nodes | NODE_SIDECARS | – | – | SC1 to SC15 | none |
| RTX nodes | RTX_NODES | – | – | RTX1 to RTX19 | the 5090 desktop (not yet, C-20) and the Arm laptop, both on offers first; the Google Cloud access (RTX_NODES §10) |
| Advisor node | ADVISOR_NODE | – | – | all rows | none for the start: a fleet DGX Spark is the advisor box for now and the three models are named (A17, A20) |
| Claude and OpenAI API compatibility | CLAUDE_API | – | – | CA0 to CA19 | the RTX boxes for its gate runs (CA13) |
| UI rows from the rival study: R3, R5, R4 (owner, 2026-12-08) | a row for the feature foreman each | – | – | all | none |
| Benchmarks: SimpleQA Verified through Ask (job rel11-ask-benchmark), Terminal-Bench 2.1, DeepSWE on arm64, three-attempt headline | the benchmark harnesses | – | – | all | none |
| Public web UI | PUBLIC_WEB | – | – | all rows | the project's domain and its hosting |
| Bots in groups | MESSENGER_GROUPS | – | – | all rows | none |
| Mac depth | MAC_NODE, the engine repository's rows | – | – | the ports, profiling, image input | none |
| Admin UI in the desktop app's style (owner, 2026-12-07) | a row for the feature foreman | – | – | all: screenshots of both before and after on the three client systems, 20 languages kept | none; in 0.9.11 unless the owner moves it to 0.9.10 |
| Test coverage | a baseline per code base, a ratchet, a CI job (job rel11-coverage) | – | – | all | none |
| A primary on Windows and macOS (owner answer Q113 of 2026-12-07: the public page is served by every node platform, Windows and macOS primaries too) | not yet specced; REMOTE_SESSIONS, KAKAO_WECHAT and MESSENGER_GROUPS mark their exclusions as superseded | – | – | the accounts service, placement, the fleet hub and the bridges as Windows services and launchd agents | none; a lead default (DECISION sent 2026-12-07) counts it in 0.9.11, and the owner may narrow it |
| Engine leak tracking | counters, a sanitizer build, a leak test, a soak slope gate (job rel11-engine-leaks) | – | – | all | none |

---

## 2. Engineering

### 2.1 Order

0. **The Codex bump first** (owner answer Q84 of 2026-12-07), starting the day after the 0.9.10 tag like every change 0.9.10 users could see: the bump lands before the held pull requests, each held pull request is then rebased onto the bumped tree and re-tested before it lands (step 2). The submodule moves to the newest upstream release, every patch in `codex-patches/` is rebased and reviewed again by the strongest model, the egress audit and Codex's own tests run on the new tree, and the patch sizes are measured again before any 0.9.11 patch spends from the budget (§2.6). Rows that add patches wait for it.
1. **Now, before the 0.9.10 tag.** Rows that no 0.9.10 user can see land (case A); the rest are built, reviewed and held as pull requests (case B). The RTX rows that run on the Google Cloud machine and the Linux build host start (RTX2, RTX3, RTX4, RTX18); the Windows CUDA rows (RTX1 and the toolchain probe) wait for the Windows RTX box, as the owner ruled for engine work before the box (Q81). Mac depth rows run on the engine's own branches.
2. **The day after the tag: the held pull requests land** in dependency order, one by one through the land queue (owner answer Q86 of 2026-12-07).
3. **Then the streams run in parallel, up to eight row jobs at once** (lead default, no answer in the 12-07 round, owner may veto, question Q82). When two rows compete for a slot, the owner's 2026-11-28 order decides among the four first features (automations, IDE extension, desk work, browser use), and rows on the critical path (§2.3) go before the rest.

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
- **Remote sessions:** RS1, RS2, RS11, RS12, RS13 (about 71.5 agent-days in all, RS16 included).
- **The advisor:** a fleet DGX Spark serves as the advisor box for now (C-19) once its node software is repaired, and the three models are named (ADVISOR_NODE A17); then AD0, AD2, AD6, AD7 and AD11 on that box.
- **Linux RTX:** the Linux side of a dual boot of the 5090 desktop (owner, 2026-12-08), which is not bought yet (C-20); the Linux RTX gate cannot pass without it.
- §2.5 sizes each chain and gives the earliest realistic ready date.
- **The JetBrains plugin:** about 11 agent-days, added by the owner on 2026-12-07.
- **Mac 0.95x:** box time for the ports and their quality nights decides it, not agents (§3.3).

### 2.4 Who does what

Box classes are described, not named, in this document; the coordinator's planner maps them to machines.

| Stream | Box class | Model class |
|---|---|---|
| Engine (RTX, Mac depth, any output-changing change) | DGX Spark lane boxes by day (08:00 to 20:00 UTC), the Mac gate and build boxes, the Google Cloud machine, then the RTX gate boxes | strongest only (lead default, no answer in the 12-07 round, owner may veto, question Q87) |
| Security-relevant rows (auth, pairing, sandbox, browser policy, deletion, egress, patches) | none or the feature's box | strongest, or a mid model with a strongest review |
| Feature rows (desk, IDE, automations, browser, remote sessions) | the Linux build host for Rust builds and tests; the Windows and Mac boxes for their rows; never the planning host for builds | mid |
| Messenger bridges | the DGX Spark primary of the test fleet, the relay box | Ragon rows, then the cheapest model |
| Docs, site, release notes | none | cheapest |
| Cheap rows (docs, tests, translations, small reviews) once a node serves Claude's API (C-17) | the build host, Claude Code pointed at a DGX Spark node | the node's own model, quality checked row by row; engine and security rows never |
| Quality nights and soaks | the night boxes 20:00 to 08:00 UTC; the Windows, Mac and RTX boxes for their own platforms | – |

### 2.5 Size, critical path and the earliest ready date (estimate of 2026-12-08)

Every number here is an estimate **[E]**. Agent-days are one row job's working day, summed from each spec's rows table after the 2026-12-07 and 2026-12-08 folds; where a spec's rounded total differs from its rows, the rows are used. Box-days are days a box class is held by a row, nights counted apart. Mac depth is not in the total: its rows live in the engine repository and box time, not agent time, sizes it.

| Feature | Agent-days | Box-days by box class | Waits on hardware or accounts not yet available |
|---|---|---|---|
| Codex bump (§2.1 step 0) and the rebase of the held pull requests | 10 | Linux build host 4 | none |
| Scheduled automations (the open phase rows, AX1 to AX7) | 20 | two DGX Spark nodes and a client 2.5; DGX Spark primary 2; Windows AMD and Mac 3 | none |
| IDE extension (I9, IX1 to IX8: JetBrains, all remote editor kinds, the `/ide` link, 20 languages) | 27 | Linux build host 14.5; Linux, Mac and Windows AMD together 5 | the Open VSX namespace, the Marketplace publisher move, the JetBrains vendor verification |
| Desk work (open phase rows 11.5, DW1 to DW7 11.5) | 24 | Windows AMD 2; Mac and Windows AMD 2; DGX Spark primary 2; a GPU window 2.5 | the Arm laptop for DW1's half; the owner's grading hour |
| Browser use (BU rows still open 19.5, BX1 to BX8 20.5) | 40 | Linux build host 4; Mac 4; a DGX Spark node and a client 3; DGX Spark primary 2; Windows AMD 3; a GPU window 2 | the Firefox and Safari store listings (Safari needs the developer membership); the Arm laptop for BX7's half |
| Remote sessions RS0 to RS16 | 71.5 | two DGX Spark nodes 42; Windows AMD and Mac 8; every gate box 3; Windows RTX 1 | the Windows RTX box (RS12, RS14) |
| KakaoTalk, WeChat and WeCom KW0 to KW15 | 35.5, plus the owner's live run | DGX Spark primary 11.5; the relay box 5; both together 12 | the test accounts after 12-17; the relay's deployment on the owner's box, which the owner sees first |
| Sidecars on Windows and macOS nodes SC1 to SC15 | 24.5 | Windows AMD 8.5; Mac 9.5; the RTX boxes 1.5; one night | the Windows RTX box and the Arm laptop (SC14) |
| RTX nodes RTX1 to RTX19 | 36.5 | Windows build runner 3; Windows RTX 5090 box 6; Arm laptop 4; the Linux side of the 5090 desktop's dual boot 4; Google Cloud machine 4 alone and 9.5 shared; 7 quality and soak nights | the Windows RTX 5090 box and the Arm laptop (not bought), the Linux RTX 5090 rows on that desktop's dual boot, access to the Google Cloud account |
| Advisor node AD0 to AD11 | 39.5 | the advisor DGX Spark 21.5; Windows AMD, Mac and DGX Spark together 3 | none for the start: a fleet DGX Spark for now, its node software repaired first; the three models are named |
| Claude and OpenAI API compatibility CA0 to CA19 | 71.5 | Linux build host about 30; DGX Spark lane box 4; two DGX Spark nodes 3; the three clients 6; every node platform 6 for the gate runs | the RTX boxes for CA13's gate runs |
| UI rows R3 (start-failure fix buttons) 3, R5 (context ring) 1.5, R4 (live per-request view) 4 | 8.5 | the three client systems 2 | none |
| Benchmarks: SimpleQA Verified through Ask 4, Terminal-Bench 2.1 with three attempts 3, DeepSWE's task images rebuilt for arm64 5, the three-attempt headline in the reports 1 | 13 | DGX Spark night boxes: one SimpleQA night and one Terminal-Bench night per engine platform in the final round; the final benchmark nights run three attempts, about three times their former box time (the reach of these nights is a lead default, question Q134) | none |
| AMD image input (C-14), unless the AMD engine's own rows already carry it | 3 | Linux AMD and Windows AMD boxes 2 | none |
| Public web UI PW1 to PW16 | 53 | Linux build host about 30; DGX Spark gate box 7; Mac 5.5; Windows AMD 3 | the domain, DNS hosting with an API, the public suffix list entry (days to weeks, outside the project's control), a machine on another network for PW12 |
| Bots in groups GR0 to GR11 | 23.5, plus the owner's live run | DGX Spark primary 16 | the test accounts after 12-17; one test group per messenger |
| A primary on Windows and macOS (Q113; not yet specced) | 15 | Windows AMD 4; Mac 4 | none |
| Admin UI in the desktop app's style (owner, 2026-12-07) | 4 | the three client systems 1 | none |
| Test coverage ratchet (job rel11-coverage) | 3 | Linux build host | none |
| Engine leak tracking and the soak slope gate (job rel11-engine-leaks) | 5 | DGX Spark lane box 2, plus the soaks below | none |
| Docs, the site in 20 languages, release notes (DOC-1 to DOC-5) | 6 | none | none |
| Release QA: the gate runs, upgrade and mixed fleet, fixes found by the gate | 8 | six final benchmark nights (one per engine platform), six 8-hour soaks, six 4-hour load soaks with eight clients, upgrade runs on each platform | every gate box present |
| **Total** | **about 542 agent-days** (about 445 on 2026-12-07; Claude and OpenAI API compatibility 71.5, the benchmarks 13, the UI rows 8.5, AMD image input 3 and the advisor's three-role measurement 1.5 added on 2026-12-08), Mac depth excluded | DGX Spark test fleet about 110 (spread over the owned DGX Sparks), plus the three-attempt final nights; Windows AMD about 27; Mac about 32; advisor DGX Spark 21.5; RTX boxes about 17; Google Cloud machine about 14 | |

**Critical path.** Three chains are longer than the rest:

1. **Throughput.** About 542 agent-days at eight row jobs at once (§2.1 step 3) is about 68 calendar days at full use. The review queue, the hourly land batches and the one-heavy-command rule on the planning host keep use nearer three quarters, so about thirteen weeks of calendar time from 2026-12-08. Cheap rows done by Ragon through Claude Code once CA11 and CA12 land (C-17) would add capacity; it is not counted until its quality is measured row by row.
2. **Remote sessions and what sits on them.** The Codex bump starts the day after the 0.9.10 tag and takes about a week and a half of calendar time with the held pull requests' rebase. Then RS0, RS1, RS4, RS9 and RS16 (the internet route's hard review), then RS12 and RS13, run in sequence: about 26 agent-days. PUBLIC_WEB's PW13 review follows its own chain. IDE I9 and the browser's reverse channel BX5 need only RS1 and RS2 and run beside the chain. About six weeks after the tag.
3. **The RTX boxes.** None is owned. The Windows RTX 5090 box and the Arm laptop are chosen by the owner from the coordinator's offers. The 32 GB packing (RTX5) runs on a Linux RTX 5090 box, and the Windows rows after it (RTX6, RTX9, RTX13, then RTX14's three quality nights and RTX15's three soak nights, RTX16, RS14, SC14) wait for it: about four weeks from the day a Linux 5090 is available. That Linux 5090 is the Windows box's second disk: the owner chose the dual boot on 2026-12-08 (RTX_NODES §10 step 3). **The 5090 desktop is not bought yet** (owner answer C-20 of 2026-12-08): the chain starts on the day it is enrolled, and with about two weeks from order to enrolment and about four weeks of chain, it must be ordered by about 2027-02-08 for the date below, decided by about 2027-01-31 with margin (question Q133). By the owner's rule a late platform holds the release (Q95), and CLAUDE_API's gate runs (CA13) wait for the same boxes.

**The release gate after the last feature row:** nightly candidates, the final benchmark night on six engine platforms, the soaks, the eight hard security reviews (DESK_WORK DW2, BROWSER_USE's, REMOTE_SESSIONS RS16, PUBLIC_WEB PW13, KAKAO_WECHAT KW15, MESSENGER_GROUPS GR9, the advisor's release gate AD1 and CLAUDE_API CA14), RG-11's gate runs on every node platform, and their fixes: about two and a half weeks.

**Earliest realistic ready date: the week of 2027-04-05** (the week of 2027-03-15 on 2026-12-07; the 2026-12-08 scope adds about three weeks, almost all of it the Claude and OpenAI API work). The owner's "about March 2027" needs both the cheap-row capacity of C-17 proving itself early and the RTX boxes ordered about two weeks earlier, by about 2027-01-25; with an order on 2027-02-08 the RTX chain and the gate end about 2027-04-08, inside the week of 2027-04-05 with no margin. The date holds only if all of these hold: the 0.9.10 tag in the week of 2026-12-14; eight job slots kept about three quarters full; the 5090 desktop and the Arm laptop ordered by about 2027-02-08 and enrolled by about 2027-02-22, so the RTX chain (with the dual boot) is done before the release gate; the fleet DGX Spark serving as the advisor box repaired and given over by the end of December; the owner steps of §4.5 done by mid-January (the public suffix list entry and the store reviews are outside parties and can take weeks); the Windows and macOS primary item sized right; and Mac depth reaching 0.95x of the rival within the same window. Each assumption that slips moves the date by about its own delay. The likeliest to slip are Mac depth, which is box-bound and not sized here, and the RTX boxes, which wait on the owner's purchase (C-20): each week the order slips past about 2027-02-08 moves the date by a week.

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
| Browser use | yes | yes (without confinement, said in the docs) | yes (lead default, no answer in the 12-07 round, owner may veto, question Q30) | clean browser | clean browser | clean browser | clean browser | clean browser | clean browser |
| Automations | yes | yes | yes | yes | yes | yes (owner answer Q42 of 2026-12-07) | yes | yes | yes |
| Remote sessions | client | client | client | host and primary | host and primary | host and primary (Q113) | host and primary (Q113) | host and primary | host and primary (Q113) |
| KakaoTalk, WeChat | – | – | – | primary | primary | – | – | – | – |
| Sidecars | – | – | – | today | today | new | new | today | new |
| RTX engine | – | – | – | – | – | – | new | new | – |
| Public web UI | browser | browser | browser | serves as primary | serves as primary | serves as primary | serves as primary | serves as primary | serves as primary |
| Bots in groups | – | – | – | primary | primary | primary (Q113) | primary (Q113) | primary | primary (Q113) |
| Advisor node (consults) | yes | yes | yes | advisor box and main node | main node | main node | main node | main node | main node |
| Claude and OpenAI API compatibility (CLAUDE_API §11, RG-11) | yes (Claude Code, the SDKs, the client smokes) | yes | yes | yes | yes | yes | yes | yes | yes |
| UI rows R3, R5, R4 | yes | yes | yes | – | – | – | – | – | – |

Every "yes" or "new" cell is one test row in the gate run of §3.8, on that platform's gate box, with a report. owner answer Q88 of 2026-12-07: node features gate on DGX Spark, Linux AMD, Windows AMD, macOS, Windows RTX and Linux RTX; client features on Linux, macOS and Windows clients (about 52 test rows, 12 added on 2026-12-08).

### 3.2 Quality nights

- One full benchmark night on the last candidate (2026-11-29 rule), on every engine platform: DGX Spark, Linux AMD, Windows AMD, macOS, Windows RTX, Linux RTX (owner answer Q89 of 2026-12-07).
- A quality night after every output-changing engine change (engine rules), including each Mac port and the RTX 32 GB tier's packing.
- **The headline is three attempts with the automatic pick, the single attempt beside it** (owner, 2026-12-08), in the release notes and the benchmark table: the final benchmark nights run three attempts per task (lead default, owner may veto, question Q134).
- **Terminal-Bench 2.1** with the same three-attempt headline; **DeepSWE** joins once its task images are rebuilt for arm64.
- **SimpleQA Verified** (the 1,000-question version) through the Ask surface on every engine platform (lead default, owner may veto, question Q134): graded by the served model with the benchmark's official grading prompt, unchanged; a worker model checks a sample of the gradings and the agreement figure is reported beside the score; the questions and right answers are stored locally with checksums beside the SWE-bench data and never fetched again, runs are offline, gradings are cached per question and answer. GAIA is a 1.0 item.
- Engine leak runs on the test boxes start after 0.9.10 ships and never displace a release night (owner, 2026-12-08).
- The judgement: PLATFORM_QUALITY's rule, no loss of 3 points or more with p < 0.05 pooled; a loss beyond the spread is reported to the owner.

### 3.3 Speed bars

| Platform | Bar in 0.9.11 |
|---|---|
| macOS | **0.95x of Splash** on the same Mac Studio (owner Q4), measured on decode and prompt reading with the same prompts, best of 3 (lead default, no answer in the 12-07 round, owner may veto, question Q94) |
| DGX Spark, Linux AMD, Windows AMD | no regression against 0.9.10 beyond the spread |
| Windows RTX, Linux RTX, the Arm laptop | measured and published, no bar (owner answer Q75 of 2026-12-07) |

### 3.4 Soaks

- Eight hours per node platform under the agent-long load, zero failures (owner answer Q90 of 2026-12-07).
- A remote-session soak: eight clients on one node for four hours (owner answer Q92 of 2026-12-07).
- Every engine platform's soak also runs the leak gate (`bench/leak/soak_sample.py` every minute, `soak_gate.py` at the end, engine `docs/memory-tracking.md`). After the first hour no leak counter on `/metrics` grows. Resident and device memory grow by at most max(2 MiB/h, 0.25 % of the mean per hour), four times the worst slope of the 0.9.10 soaks. The soak's load drains for 2 minutes at least every 30 minutes so the counters are read at idle points. Before the soak, each platform's box runs the leak test once (`bench/leak/workload.py`, about 30 minutes), and it must pass. The soak report carries the gate's table.

### 3.5 Feature quality sets

- Desk work: the 60-task set, at least 70 % (D7), the judge calibrated once by the owner on 15 tasks (owner answer).
- Browser use: its quality set and the injection suite; below its bar the date moves (owner answer Q29 of 2026-12-07).
- IDE extension and automations: their conformance suites against upstream's behaviour.
- New tasks each release: a model writes ten new tasks per release and the owner approves the list once (lead default, no answer in the 12-07 round, owner may veto, question Q91).

### 3.6 The egress audit

Every new path is a named exception with a test: browser (both browsers, unattended read-only), the bridges, remote sessions (relay, cloud, the reverse channel), the sidecars on Windows and macOS, the RTX nodes, the public web UI's route through the relay box, the shared KakaoTalk relay, the advisor box's channel, the bots in groups, Claude Code started by `ragon claude` (C-6) and the Claude and OpenAI clients on the local network (C-7, CLAUDE_API CL-44) (lead default, no answer in the 12-07 round, owner may veto, question Q93).

### 3.7 Person steps

Automated before the release by screen tests and test bots; the owner checks after the release (2026-11-29 rule). Two exceptions need the owner before the release: the live messenger run in Korea and China (KW13) and the one-hour calibration of the desk judge.

### 3.8 The release gate

| # | Gate | Pass |
|---|---|---|
| RG-1 | Every feature's own gate on every platform in its table (§3.1) | each report green |
| RG-2 | Quality nights (§3.2) | no loss by the rule on any engine platform |
| RG-3 | Speed (§3.3) | the Mac at 0.95x or better; no regression elsewhere |
| RG-4 | Soaks (§3.4) | zero failures; the leak test and the leak gate pass on every engine platform |
| RG-5 | Feature quality sets (§3.5) | desk at 70 % or more; browser at its bar |
| RG-6 | Egress audit, every new path (§3.6) | exit 0 |
| RG-7 | The full test suite on the release branch, and Codex's own tests on the patched tree | green |
| RG-8 | Hard security reviews of every row that needed one | findings fixed or ruled out in writing |
| RG-9 | Upgrade from 0.9.10 on every node platform, and a mixed fleet during the upgrade (owner answer Q96 of 2026-12-07) | nodes update and roll back on a forced failure; the mixed fleet serves |
| RG-10 | Docs and site (§4.3) | built; every new feature documented |
| RG-11 | "Fully compatible with Claude and OpenAI" (CLAUDE_API §11, C-4) | all seven items of CLAUDE_API §11 on every node platform: both conformance suites (a case also passes when the feature is ignored or mapped as its case says and named in `ragon-compat`), the Claude Code sessions in the terminal and the IDE extension, both Agent SDK loops and the upstream Codex CLI, Cline, Continue and OpenHands smokes from Linux, macOS and Windows clients, the embeddings and audio routes, the egress case of `ragon claude`, the takeover tests of CA19, and the public conformance table generated from that run |

---

## 4. Release

### 4.1 Ready when

All of RG-1 to RG-11 are green on one candidate. There is no date (owner Q1). A platform whose gate box has not arrived holds the release (owner Q3; owner answer Q95 of 2026-12-07).

### 4.2 The order of steps

1. The release branch is cut from `main` when the last feature's rows have landed; `main` keeps moving.
2. Nightly automatic candidates from the release branch; each runs the gate rows that need no person.
3. When a candidate is green on RG-1 and RG-4 to RG-8: the final benchmark night on every engine platform (RG-2, RG-3), and RG-11's gate runs on every node platform.
4. The release notes: what is new per feature, the measured speeds of every platform in the benchmark table, plainly (owner answer Q98 of 2026-12-07), the platform labels.
5. The owner's word to publish (as for every release so far).
6. Publish; pre-releases before it as for earlier releases.
7. The fleet updates to the release; the post-release person check by the owner; problems become a patch release.

### 4.3 Docs and site rows

| Row | What | Model |
|---|---|---|
| DOC-1 | User docs for each feature, written with the feature (lead default, no answer in the 12-07 round, owner may veto, question Q97), each risk of §4.6 in its own words on the page where the feature is turned on | cheapest |
| DOC-2 | The platforms page: Windows RTX, Linux RTX, the Arm laptop, sidecars on Windows and macOS nodes | cheapest |
| DOC-3 | The fit card: the RTX 5090 tier and the Arm laptop | cheapest |
| DOC-4 | The site in all its languages on the release day: the new features and platforms | cheapest, with the translation check of the site |
| DOC-5 | The release notes and the benchmark table | mid |

No host name, address or person in any of them; the public text says "DGX Spark".

### 4.4 If a feature is late

The date moves; no feature leaves 0.9.11 (owner Q3). The coordinator reports the slowest gate each week with its estimate, and asks the owner only when an estimate changes by more than a week or a gate box is missing. A 0.9.12 follows for what is left out, and 1.0 does not follow directly (owner answer Q99 of 2026-12-07).

### 4.5 The owner's steps

1. Choose and buy the Windows RTX 5090 gate box and the Arm laptop from the coordinator's shortlist (RTX-b, RTX-e); enrol each with the ssh script.
1a. Done 2026-12-08: the Linux RTX 5090 rows run on a dual boot of the 5090 desktop (RTX_NODES §10 step 3). The desktop itself is not bought yet (C-20); the date above assumes it is ordered by about 2027-02-08 (question Q133).
2. Register the KakaoTalk and WeChat test accounts after 12-17 (MESSENGERS_KAKAO_WECHAT §10; owner answer Q55 of 2026-12-07).
2a. (Beside step 1's purchases, RTX-b and RTX-e.) Give the fleet access to the Google Cloud account and its included credit (RTX_NODES §10 step 4).
2b. Done 2026-12-08: a fleet DGX Spark is the advisor box for now, and the three models are DeepSeek-V4-Pro-0813, GLM-5.2 and Kimi K3 (ADVISOR_NODE A17 to A20); a further DGX Spark is decided after the measurements.
2c. The project's domain for the public web UI's free names (PUBLIC_WEB) and for the shared KakaoTalk relay (MESSENGERS_KAKAO_WECHAT §16.5). Both services run on the owner's existing relay box (owner's word, 2026-12-07) as separate units with their own user and ports; the owner's own services there are never touched, and the owner sees and confirms the deployment first.
3. Open VSX: the namespace step; the VS Code Marketplace: move the publisher to the project account (owner answer).
4. The browser extension store listings for Firefox and Safari (owner answer).
5. JetBrains: the marketplace vendor's verification (IDE_EXTENSION §11).
6. One hour to grade 15 desk tasks for the judge's calibration.
7. The live messenger run in Korea and China before the release.
8. The word to publish.

### 4.6 Risks the owner accepted

The owner chose each of these on 2026-12-07 knowing its cost. The specs carry them as decisions; this plan states them plainly and the docs row DOC-1 puts each on the page where the feature is turned on. None is softened or reversed by a row.

- **The public web UI with password-only sign-in and nothing refused from the internet** (PUBLIC_WEB W0.5, Q113, Q114). Anyone who learns or guesses one admin's password, from anywhere on the internet, gets the admin pages and Full Access on the node: commands as the node's user, the user's files and connected Apps. The only guards are the password length, the rate limits and lockout, the logging and the hard security review PW13. There is no second factor in 0.9.11. The same holds for the phone page reached from the internet (REMOTE_SESSIONS RS-3).
- **An expired certificate keeps serving** (Q110). Every visitor's browser warns, a returning visitor cannot click through because of HSTS, and nothing forces a lapsed renewal to be fixed beyond the admin's notice.
- **The shared KakaoTalk relay reads the message text in transit** (Q123). Whoever operates the relay or takes over its host can read KakaoTalk messages and answers while they pass; nothing is stored. A user with an own relay box avoids it.
- **Signal groups go through the owner's own account** (Q121). The bridge sees every message of every Signal group the owner is in, and the bot's answers appear under the owner's own name.

---

## 5. Open points (answers and defaults)

| Question | Default |
|---|---|
| Q28 BU20 patch | ANSWERED: allowed, its bytes from the release budget |
| Q29 browser below its bar | ANSWERED: The date moves |
| Q30 browser on Windows clients | Lead default (no answer in the 12-07 round, owner may veto): tested on Windows x64 and the Arm laptop |
| Q34 where automations run | ANSWERED (corrected): asked of the user at creation |
| Q42 automations on Mac and Windows nodes | ANSWERED: Yes |
| Q55 messenger test accounts | ANSWERED: after 12-17 |
| Q62 macOS search runtime | Coordinator default (owner may veto): The packed runtime of desk work |
| Q75 RTX speed | ANSWERED: measured and published; the 1.0 bar from the first measurement |
| Q81 RTX engine before the box | ANSWERED: the 5090 work waits; the Google Cloud card starts now |
| Q82 row jobs at once | Lead default (no answer in the 12-07 round, owner may veto): up to eight |
| Q83 patch-cap raises | ANSWERED: one release budget (§2.6) |
| Q84 Codex release | ANSWERED: the newest upstream release at the start |
| Q86 held pull requests | ANSWERED: One by one, from the day after the tag |
| Q87 Mac depth rows | Lead default (no answer in the 12-07 round, owner may veto): engine rules |
| Q88 platforms per feature | ANSWERED: Node features on DGX Spark, Linux AMD, Windows AMD, macOS, Windows RTX and Linux RTX; client features on Linux, macOS and Windows clients |
| Q89 benchmark nights | ANSWERED: Every engine platform |
| Q90 soak | ANSWERED: 8 hours |
| Q91 new quality tasks | Lead default (no answer in the 12-07 round, owner may veto): ten per release, approved by the owner |
| Q92 remote-session soak | ANSWERED: Eight clients, four hours |
| Q93 egress audit | Lead default (no answer in the 12-07 round, owner may veto): every new path |
| Q94 Mac speed method | Lead default (no answer in the 12-07 round, owner may veto): same Mac Studio, decode and prompt reading, best of 3 |
| Q95 a late platform | ANSWERED: Holds the release |
| Q96 mixed fleet | ANSWERED: Must work |
| Q97 docs | Lead default (no answer in the 12-07 round, owner may veto): with each feature |
| Q98 speeds in the notes | ANSWERED: every platform |
| Q99 after 0.9.11 | ANSWERED: a 0.9.12 first; 1.0 does not follow directly; 1.0 in spring 2027 after 0.9.12; 0.9.11 not split |
| Q125 Claude model names (CLAUDE_API P1) | ANSWERED (C-2): every Claude name accepted, the node's model serves, the answer says which |
| Q126 image URLs on the Claude route (CLAUDE_API P2) | Lead default (owner may veto): fetched by the node under ragon-fetch's rules, refused at `/airgapped on` |
| Q127 the Claude apps and the claim (CLAUDE_API P3) | ANSWERED (C-1): Claude Code (terminal and IDE), apps on the API and SDKs, the takeover; the desktop app not chosen |
| Q128 parallel tool calls on the Claude route (CLAUDE_API P4) | Lead default (owner may veto): allowed unless the request disables them |
| Q129 web search and fetch as Claude server tools (CLAUDE_API P5) | Lead default (owner may veto): served through the node's sidecars |
| Q130 recorded vendor answers as test fixtures (CLAUDE_API P6) | Lead default (owner may veto): no; the suites come from the public references only |
| Q131 `AGENTS.md` and `CLAUDE.md` together (CLAUDE_API P7) | Lead default (owner may veto): both read, `AGENTS.md` first |
| Q132 Claude Code's permission settings in Ragon (CLAUDE_API P8) | Lead default (owner may veto): never widening Ragon's sandbox or air-gap level; bypass not taken over |
| Q133 when the 5090 desktop and the Arm laptop are bought (§2.5) | Open, the owner decides (each purchase on the owner's word; C-20: not yet). The date assumes an order by about 2027-02-08; March needs about 2027-01-25; each week later moves the date a week |
| Q134 the benchmark rulings' reach (§3.2) | Lead default (owner may veto): SimpleQA Verified on every engine platform, and the final benchmark nights at three attempts per task (about three times their former box time) |
| Q135 a 48 GB Mac (FIT_CARD §3.1) | Lead default (owner may veto): the warning tier of 32 GB Macs until the 48 GB study gives it a row |
| Q136 the takeover of Claude Code's files in the default mode (CLAUDE_API P9) | Lead default (owner may veto): the default mode, a repository's hooks and permission rules only after the user trusts it once |
