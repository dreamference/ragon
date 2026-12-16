# Benchmarks

Each release's result on SWE-bench Verified, against the default of the release before it: the
tasks solved out of the tasks run, the p-value of the paired comparison where there is one, and the
wall time of the run. Only numbers tied to a release are published.

!!! note "How to read these numbers"
    Measured on a DGX Spark with the project's harness; it compares configurations, it is not a leaderboard score.

| Release | Benchmark | Solved | Previous default | Difference | p-value | Wall time |
| --- | --- | --- | --- | --- | --- | --- |
| 0.9.10 | SWE-bench Verified | 60 of 83 | 0.9.9: 56 of 83 | +4 | 0.503 | 11.7 h |

## Every number, with its history

The history of every published SWE-bench number, slice by slice: [SWE-bench history](swe-bench-history.md)
