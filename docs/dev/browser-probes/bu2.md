# BU2 probe findings: the clean browser (P0.1-P0.4, P0.8)

Measured 2026-12-03. Probe sources: the coordinator's scratch directory `browser-probes/clean/` (`probe.py`, `snapshot_tokens.py`, `tools_tokens.py`, `urls.txt`, `data/`). Linux box: a GB10 node (aarch64, Ubuntu 24.04, kernel 6.17), driven over ssh, no model server touched. Mac box: the Mac gate box (macOS 27.2, arm64, no sudo).

## P0.1 Clean-browser sources

| Source | Linux arm64 | Mac gate box |
|---|---|---|
| Snap `chromium` (stable channel) | 157.0.8103.38 installed; the channel carries 158.0.8127.88. Strict confinement; the launcher is `/snap/bin/chromium`, the real binary is `/snap/chromium/current/usr/lib/chromium-browser/chrome` | none |
| Ubuntu deb `chromium-browser` | a transitional package (`2:1snap1-0ubuntu2`) that installs the snap; no deb browser | none |
| Vendor deb `google-chrome-stable` | exists for arm64: 152.0.7977.82 on one box; ships a setuid `chrome-sandbox` and an AppArmor profile `chrome` with `userns` | none installed |
| Chrome for Testing | `linux-arm64` is in the stable download list: 158.0.8127.107 | `mac-arm64` zip, 200 MB, 381 MB unpacked; unquarantined when fetched with curl |
| Homebrew casks | not applicable | `google-chrome` 158.0.8127.89, `chromium` (latest); Homebrew 7.0.15 present, no browser app installed (only Safari) |

Mac check, run from a temporary directory and removed afterwards:

```
"Google Chrome for Testing" --headless=new --user-data-dir=<tmp> --no-first-run --dump-dom 'data:text/html,<p>hi</p>'
<html><head></head><body><p>hi</p></body></html>
codesign: flags=0x20002(adhoc,linker-signed), TeamIdentifier=not set
```

The zip fetched by curl ran with no Gatekeeper prompt and no root step. It is ad-hoc signed, so a notarized product build needs its own signing.

Snap confinement: the snap writes its profile under its own common data directory (a `--user-data-dir` outside it is refused or silently redirected by the confinement); a browser started through the snap launcher is moved by snapd into its own transient systemd scope (see P0.2).

## P0.2 PSS on ten real pages, and the cgroup cap

`probe.py` starts the snap Chromium (`--headless=new`, one profile, `--remote-debugging-pipe`), loads each URL in turn in one tab, waits for load, sums PSS from `/proc/<pid>/smaps_rollup` over the browser's process tree, and fetches the accessibility tree.

| Page | Load (s) | PSS (MiB) | Processes |
|---|---|---|---|
| Wikipedia article | 3.7 | 493 | 14 |
| Hacker News front page | 4.2 | 443 | 14 |
| GitHub repository page | 4.0 | 533 | 14 |
| BBC News | 3.4 | 486 | 15 |
| NYTimes front page (block page, not the article: 4 AX nodes, P0.8) | 3.4 | 476 | 16 |
| Reddit subreddit (block page, not the subreddit: 40 AX nodes, P0.8) | 3.8 | 556 | 16 |
| Amazon front page (block page, not the storefront: 39 AX nodes, P0.8) | 4.4 | 445 | 15 |
| MDN article | 3.3 | 428 | 13 |
| Stack Overflow question list | 3.4 | 511 | 13 |
| The Verge front page | 4.7 | 671 | 15 |

Idle browser before the first load: 291 MiB PSS, 10 processes. After the ten pages, the tab still open: 671 MiB, 15 processes. Range over the ten pages: 428 MiB to 671 MiB. Three of the ten rows (NYTimes, Reddit, Amazon) are block or consent-wall pages, not the articles or front pages their rows name, so their PSS measures a block page; they are kept in the table for the record and left out of the sizing. Over the seven real pages (Wikipedia, Hacker News, GitHub, BBC News, MDN, Stack Overflow, The Verge): range 428 MiB (MDN) to 671 MiB (The Verge), median 493 MiB, mean 509 MiB. The browser as one tree is sized at about 700 MiB per tab on those seven pages, peaking at 671 MiB on The Verge, and 300 MiB before the first page. The load column is the seconds `probe.py` waited for the load event.

The cgroup cap, `systemd-run --user --scope -p MemoryMax=<cap> -p MemorySwapMax=0 <command>`, on a user session (cgroup v2, controllers `cpu memory pids` delegated):

| Command | Cap | Result |
|---|---|---|
| inner `chrome` binary, Wikipedia article, `--dump-dom` | 100 MiB | killed, exit code 137 |
| same | 600 MiB | page dumped, 699,774 bytes, exit code 0 |
| `/snap/bin/chromium` (the launcher) | 120 MiB | NOT capped: page dumped, 762,568 bytes, exit code 0 |

Finding: a cap set on the snap launcher does not bind the browser, because snapd moves the browser into its own scope. The cap needs the inner binary (path above), which runs outside the snap's confinement when started from a user session (P0.3). A source that is not a snap takes the cap directly.

Scope of this table: it proves the mechanism only (snapd escapes a launcher scope, while the inner `chrome` binary obeys `MemoryMax`). The 100 MiB and 600 MiB `--dump-dom` runs are not a sizing: 600 MiB sits below the heavy real tabs measured above (671 MiB on The Verge). The production clean-browser `MemoryMax` scope cap (row BU29, section 5.4 of the spec) must be sized above the base plus the per-tab figure, 300 MiB base + 700 MiB x max_tabs; for 3 tabs that is 2.4 GiB, so the cap is set at 2.5 GiB or more, not at 600 MiB.

## P0.3 The sandbox under AppArmor on a node

State of the node: `kernel.apparmor_restrict_unprivileged_userns = 1`; `/proc/self/attr/current` reads `unconfined` over ssh (the permissive PyCharm profile does not apply to units or ssh jobs).

| Run | Result |
|---|---|
| `/snap/bin/chromium --headless=new --dump-dom` | works, default sandbox |
| inner `chrome` binary started directly, default sandbox | works: the setuid helper `chrome-sandbox` (root, mode 4555) beside the binary is used |
| `unshare -Ur true` from the same shell | fails: `write failed /proc/self/uid_map: Operation not permitted` (the user-namespace route is closed for an unconfined process) |
| inner binary copied to another directory | does not start: `libffmpeg.so` not found (the sibling libraries are required) |

Sandbox state of a running browser (inner binary, default flags, from the process table): renderer and utility processes show `NoNewPrivs: 1` and `Seccomp: 2` (filter mode) and sit in their own namespaces (their `/proc/<pid>/ns/*` links cannot be read by the parent); the GPU process shows `Seccomp: 0` and the host's namespaces, which is the Chromium design for the GPU process.

Finding: on a node with the userns restriction on, a Chromium without a setuid helper and without an AppArmor profile that grants `userns` cannot build its sandbox; the snap works through its helper, the vendor deb works through its helper and a profile (`/opt/google/chrome/chrome` with `flags=(unconfined)` and `userns`). A source added later (Chrome for Testing) needs either a profile or the setuid helper; `--no-sandbox` is not an option for the agent's browser.

## P0.4 `strace -f` through the sandbox

| Command | Result |
|---|---|
| `strace -f` on `/snap/bin/chromium` | follows only the launcher (8 to 10 `execve`): `snap-confine` is setuid and strace loses it; no browser socket is traced |
| `strace -f` on the inner binary, default sandbox | the browser aborts: `The setuid sandbox is not running as root ... An unprivileged process using ptrace on it`; `Zygote process exited prematurely with exit code 82`; exit code 134 |
| `strace -f` on the inner binary, `--no-sandbox` | works: 104 lines, 7 `execve`, exit code 0 |

Finding: the network of a sandboxed browser cannot be audited with `strace -f` at the browser's command line, because ptrace and the setuid sandbox exclude each other (`kernel.yama.ptrace_scope = 1`). The audit has to run on the sandbox-off arm (the sandbox's own code is not the subject) or from outside: a network namespace or a firewall counter on the browser's cgroup. Under `--no-sandbox` the egress test of `http://example.com/` shows: 14 `connect` calls to the stub resolver on port 53, one to port 80 and 7 to port 443 on addresses outside the page's host (the browser's own background services: 4 distinct addresses), and sockets to the user's and the system's D-Bus. Background networking therefore needs `--disable-background-networking` and the related flags before an egress audit can pass.

## P0.8 Snapshot sizes and the cost of the tool list

Tokenizer: the default model's `tokenizer.json`, offline, no server. `snapshot_tokens.py` prunes the DevTools accessibility tree of each page to the spec's shape (headings, landmarks, text, interactive elements with `[ref=eN]`) and counts tokens. The ten pages are those of P0.2; raw is the unpruned tree as JSON.

| Page | AX nodes | Raw tokens | Pruned tokens | Refs |
|---|---|---|---|---|
| Wikipedia article | 7,805 | 1,073,427 | 29,659 | 745 |
| Hacker News | 1,454 | 206,831 | 5,939 | 197 |
| GitHub repository | 2,053 | 334,138 | 6,079 | 159 |
| BBC News | 1,612 | 218,101 | 6,226 | 101 |
| NYTimes | 4 | 639 | 0 | 0 |
| Reddit | 40 | 12,792 | 183 | 6 |
| Amazon | 39 | 4,938 | 115 | 3 |
| MDN article | 1,064 | 146,451 | 4,757 | 133 |
| Stack Overflow | 4,350 | 555,612 | 8,321 | 189 |
| The Verge | 2,417 | 324,835 | 7,773 | 171 |

Pruned size over all ten pages, including the three near-empty ones: median 6,009 tokens, mean 6,905 tokens, maximum 29,659 tokens. Over the seven real pages (the three near-empty ones left out), which are the figures that size the cap: median 6,226 tokens, mean 9,822 tokens, maximum 29,659 tokens. With the spec's default cap of 4,000 tokens, 7 of the 10 pages are cut, so `max_tokens` truncation with a continuation marker is the normal case on a content page. Three pages (NYTimes, Reddit, Amazon) returned a near-empty tree (0 to 183 tokens) in a headless browser with a fresh profile: a consent wall or bot check, not a pruning result; the snapshot tool must say so ("page shows a block") instead of returning an empty list.

Tool list: the sixteen tools of spec §4.1 with the argument sets and one-sentence descriptions of that table: 814 tokens as a function list (3,796 bytes), 783 tokens in the MCP `tools/list` shape (3,588 bytes), about 51 tokens per tool. The 16 tools are therefore under 1,000 tokens in every turn that carries them; longer descriptions with the rules of §6 and §7 will raise this, and the budget line for the final text is 2,000 tokens.
