# Test coverage

Coverage is measured for every code base in the repository and recorded in
`tests/coverage_baseline.json`; `tests/test_coverage.py` and the `coverage` workflow keep it from
falling. The tables below are generated (`python scripts/coverage.py baseline` rewrites them, and
`tests/test_coverage.py` fails when they are stale); the commands and the rules are in
[testing.md](testing.md#test-coverage).

What is counted:

- **Python**: statements and branches of `dreamference/` (pytest-cov), one unit per package.
  `tests/` is not counted.
- **Rust**: lines of every crate's own `src/`, from cargo-llvm-cov on the build host: the launcher
  and the leaf crates that are members of the exported Codex workspace, and, each in its own
  folder, `ragon-web-rs`, `ragon-code-rs`, `ragon-docs-rs` and the crates with their own
  `[workspace]` (`automations*`, `profile`, `image-search`, `names`, `search-service`). Integration tests and `codex/` are not counted. llvm-cov
  reports no branches on the stable toolchain, so the Rust branch column is empty.
- **TypeScript**: lines and branches of `src/` in `desktop/electron` and `desktop/ui` (vitest, v8
  provider); test files are excluded by the runner.

<!-- coverage:begin -->

Baseline of 2026-12-18 at commit `f31cc6778` (line coverage %; branches where the tool reports them).

| Code base | Lines % | Branches % |
| --- | ---: | ---: |
| python | 94.7 | 89.1 |
| rust | 85.1 | - |
| typescript | 57.2 | 53.6 |

### python

| Unit | Lines % | Branches % | Lines covered / total |
| --- | ---: | ---: | ---: |
| dreamference | 93.1 | 86.7 | 121 / 130 |
| dreamference/accounts | 94.4 | 86.9 | 7184 / 7613 |
| dreamference/admin | 88.9 | 76.3 | 9411 / 10584 |
| dreamference/audit | 93.9 | 90.6 | 2268 / 2415 |
| dreamference/chat | 97.8 | 94.1 | 4000 / 4091 |
| dreamference/cli | 96.8 | 91.7 | 3586 / 3705 |
| dreamference/config | 97.1 | 96.8 | 1460 / 1504 |
| dreamference/context_engine | 99.4 | 97.7 | 348 / 350 |
| dreamference/forge | 98.9 | 95.5 | 2731 / 2762 |
| dreamference/hardware | 95.1 | 90.2 | 3704 / 3894 |
| dreamference/mcp_server | 93.7 | 91.7 | 385 / 411 |
| dreamference/night_shift | 94.5 | 87.7 | 4692 / 4963 |
| dreamference/node | 94.7 | 91.5 | 7966 / 8408 |
| dreamference/remote | 95.7 | 93.9 | 3245 / 3390 |
| dreamference/runner | 92.4 | 84.7 | 2286 / 2474 |
| dreamference/swe_bench | 97.4 | 93.9 | 5319 / 5462 |
| dreamference/vllm_server | 96.6 | 93.5 | 7623 / 7888 |
| **total** | 94.7 | 89.1 | 66329 / 70044 |

### rust

| Unit | Lines % | Branches % | Lines covered / total |
| --- | ---: | ---: | ---: |
| ragon-code-rs | 67.8 | - | 7405 / 10919 |
| ragon-docs-rs | 79.6 | - | 10454 / 13129 |
| ragon-rs (launcher) | 82.8 | - | 34164 / 41256 |
| ragon-rs/airgapped | 97.9 | - | 1243 / 1270 |
| ragon-rs/apps | 89.3 | - | 1060 / 1187 |
| ragon-rs/automations | 73.4 | - | 1827 / 2490 |
| ragon-rs/automations-cli | 78.0 | - | 1697 / 2175 |
| ragon-rs/automations-runner | 71.5 | - | 632 / 884 |
| ragon-rs/automations-sched | 69.7 | - | 1056 / 1515 |
| ragon-rs/browser | 88.0 | - | 16798 / 19092 |
| ragon-rs/chat | 87.5 | - | 9950 / 11370 |
| ragon-rs/delegate | 84.1 | - | 4855 / 5772 |
| ragon-rs/desk | 87.5 | - | 3733 / 4264 |
| ragon-rs/digest | 93.2 | - | 1382 / 1483 |
| ragon-rs/image-search | 71.7 | - | 1229 / 1714 |
| ragon-rs/log | 86.3 | - | 1037 / 1202 |
| ragon-rs/loop-guard | 98.5 | - | 404 / 410 |
| ragon-rs/masking | 95.9 | - | 1026 / 1070 |
| ragon-rs/model-transfer | 78.8 | - | 479 / 608 |
| ragon-rs/monitor | 86.5 | - | 2570 / 2972 |
| ragon-rs/names | 85.6 | - | 799 / 933 |
| ragon-rs/node-locator | 92.7 | - | 1379 / 1487 |
| ragon-rs/node-monitor | 91.0 | - | 8764 / 9630 |
| ragon-rs/node-package | 92.4 | - | 1186 / 1284 |
| ragon-rs/profile | 82.2 | - | 1856 / 2257 |
| ragon-rs/remote-node | 93.0 | - | 2658 / 2858 |
| ragon-rs/safegit | 99.0 | - | 387 / 391 |
| ragon-rs/search-service | 85.0 | - | 6215 / 7311 |
| ragon-rs/signal | 82.3 | - | 7628 / 9264 |
| ragon-rs/skills | 95.1 | - | 3546 / 3729 |
| ragon-rs/supervisor | 92.4 | - | 8640 / 9351 |
| ragon-rs/sync | 75.9 | - | 1673 / 2203 |
| ragon-rs/test-home-macros | 93.8 | - | 15 / 16 |
| ragon-rs/tools | 97.1 | - | 534 / 550 |
| ragon-rs/web | 87.2 | - | 37907 / 43466 |
| ragon-web-rs | 96.0 | - | 4607 / 4799 |
| **total** | 85.1 | - | 190795 / 224311 |

### typescript

| Unit | Lines % | Branches % | Lines covered / total |
| --- | ---: | ---: | ---: |
| desktop/electron | 76.9 | 66.9 | 3999 / 5203 |
| desktop/ui | 52.2 | 50.3 | 10557 / 20237 |
| **total** | 57.2 | 53.6 | 14556 / 25440 |

#### Trend

| Date | Commit | python | rust | typescript |
| --- | --- | ---: | ---: | ---: |
| 2026-12-07 | f4c4dc03e | 96.5 | 84.6 | 60.4 |
| 2026-12-18 | f31cc6778 | 94.7 | 85.2 | 57.2 |
| 2026-12-18 | f31cc6778 | 94.7 | 85.1 | 57.2 |
| 2026-12-18 | f31cc6778 | 94.7 | 85.1 | 57.2 |

<!-- coverage:end -->
