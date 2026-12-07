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
  `[workspace]` (`automations*`, `profile`). Integration tests and `codex/` are not counted. llvm-cov
  reports no branches on the stable toolchain, so the Rust branch column is empty.
- **TypeScript**: lines and branches of `src/` in `desktop/electron` and `desktop/ui` (vitest, v8
  provider); test files are excluded by the runner.

<!-- coverage:begin -->

Baseline of 2026-12-07 at commit `f4c4dc03e` (line coverage %; branches where the tool reports them).

| Code base | Lines % | Branches % |
| --- | ---: | ---: |
| python | 96.5 | 92.0 |
| rust | 84.6 | - |
| typescript | 60.4 | 55.7 |

### python

| Unit | Lines % | Branches % | Lines covered / total |
| --- | ---: | ---: | ---: |
| dreamference | 93.3 | 89.3 | 111 / 119 |
| dreamference/accounts | 95.2 | 87.6 | 3355 / 3524 |
| dreamference/admin | 89.8 | 79.4 | 5391 / 6002 |
| dreamference/audit | 96.9 | 93.7 | 2224 / 2296 |
| dreamference/chat | 99.5 | 97.8 | 3412 / 3428 |
| dreamference/cli | 96.8 | 91.8 | 3449 / 3564 |
| dreamference/config | 97.4 | 95.9 | 1341 / 1377 |
| dreamference/context_engine | 99.4 | 97.7 | 348 / 350 |
| dreamference/forge | 98.9 | 95.5 | 2727 / 2758 |
| dreamference/hardware | 95.3 | 90.6 | 3671 / 3851 |
| dreamference/mcp_server | 98.9 | 96.3 | 360 / 364 |
| dreamference/night_shift | 95.6 | 88.5 | 4607 / 4818 |
| dreamference/node | 97.2 | 93.9 | 7278 / 7484 |
| dreamference/remote | 99.0 | 98.3 | 2266 / 2290 |
| dreamference/runner | 99.0 | 96.3 | 1674 / 1690 |
| dreamference/swe_bench | 99.2 | 96.3 | 5275 / 5318 |
| dreamference/vllm_server | 97.1 | 95.2 | 5679 / 5850 |
| **total** | 96.5 | 92.0 | 53168 / 55083 |

### rust

| Unit | Lines % | Branches % | Lines covered / total |
| --- | ---: | ---: | ---: |
| ragon-code-rs | 67.7 | - | 7364 / 10880 |
| ragon-docs-rs | 79.6 | - | 10397 / 13056 |
| ragon-rs (launcher) | 83.7 | - | 29106 / 34778 |
| ragon-rs/airgapped | 97.9 | - | 1243 / 1270 |
| ragon-rs/apps | 88.7 | - | 1053 / 1187 |
| ragon-rs/automations | 73.4 | - | 1827 / 2490 |
| ragon-rs/automations-cli | 78.0 | - | 1697 / 2175 |
| ragon-rs/automations-runner | 71.5 | - | 632 / 884 |
| ragon-rs/automations-sched | 69.1 | - | 1027 / 1486 |
| ragon-rs/browser | 89.7 | - | 4231 / 4715 |
| ragon-rs/chat | 84.6 | - | 6574 / 7768 |
| ragon-rs/delegate | 84.1 | - | 4855 / 5772 |
| ragon-rs/desk | 85.0 | - | 2613 / 3075 |
| ragon-rs/digest | 93.2 | - | 1382 / 1483 |
| ragon-rs/log | 86.0 | - | 1034 / 1202 |
| ragon-rs/loop-guard | 98.5 | - | 404 / 410 |
| ragon-rs/masking | 95.9 | - | 1026 / 1070 |
| ragon-rs/monitor | 86.5 | - | 2570 / 2972 |
| ragon-rs/node-locator | 92.6 | - | 1369 / 1478 |
| ragon-rs/node-monitor | 91.0 | - | 8757 / 9623 |
| ragon-rs/profile | 82.9 | - | 1872 / 2257 |
| ragon-rs/safegit | 99.0 | - | 387 / 391 |
| ragon-rs/signal | 81.7 | - | 6333 / 7755 |
| ragon-rs/skills | 94.8 | - | 3344 / 3528 |
| ragon-rs/supervisor | 86.8 | - | 2776 / 3198 |
| ragon-rs/sync | 75.9 | - | 1673 / 2203 |
| ragon-rs/test-home-macros | 93.8 | - | 15 / 16 |
| ragon-rs/tools | 97.1 | - | 534 / 550 |
| ragon-rs/web | 89.5 | - | 25220 / 28168 |
| ragon-web-rs | 96.0 | - | 4598 / 4790 |
| **total** | 84.6 | - | 135913 / 160630 |

### typescript

| Unit | Lines % | Branches % | Lines covered / total |
| --- | ---: | ---: | ---: |
| desktop/electron | 75.7 | 67.1 | 3324 / 4391 |
| desktop/ui | 54.6 | 51.6 | 6269 / 11491 |
| **total** | 60.4 | 55.7 | 9593 / 15882 |

#### Trend

| Date | Commit | python | rust | typescript |
| --- | --- | ---: | ---: | ---: |
| 2026-12-07 | f4c4dc03e | 96.5 | 84.6 | 60.4 |

<!-- coverage:end -->
