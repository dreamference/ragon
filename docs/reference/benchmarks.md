# Benchmarks

Compare how many SWE-bench Verified tasks each measured Ragon release solved against the previous release's default settings.

Start with **Solved** and **Previous default** to compare the two runs. **Wall time** is the total time for the measured run. The **p-value**, where available, comes from the paired comparison.

!!! note "How to read these numbers"
    These runs compare Ragon configurations measured on a DGX Spark.

| Release | Benchmark | Solved | Previous default | Difference | p-value | Wall time |
| --- | --- | --- | --- | --- | --- | --- |
| 0.9.10 | SWE-bench Verified | 60 of 83 | 0.9.9: 56 of 83 | +4 | 0.503 | 11.7 h |

## Every number, with its history

See the individual runs and their variation in the [SWE-bench history](swe-bench-history.md)
