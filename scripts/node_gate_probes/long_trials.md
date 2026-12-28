# Recording G15, G16, G19 and G20

Before collecting data, allocate a unique `NODE_GATE_RUN_ID`, set
`NODE_GATE_CANDIDATE` to the build being exercised and record the scheduled
start as `NODE_GATE_TRIAL_SINCE` (UTC Unix seconds). Supply the same values
to the gate. Point `NODE_GATE_RESULTS` at the directory containing the run.
These probes read finished observations. The trial recorder on the node or
harness must capture them during the experiment.

Write one JSON Lines journal per row under
`$NODE_GATE_RESULTS/$NODE_GATE_RUN_ID/{Linux,Darwin}/G<number>.jsonl`.
Every line has an integer timestamp `at` in UTC Unix seconds and an `event`.
Open with a `start` record containing the observed `candidate`, `run`,
`platform` (as reported by uname) and `row`. Append observations in time order.
When collection finishes, append `finish` with the recorder's `exit` code
and the number of observation records in `count`. Preserve failed observations.
The gate reads the same journal whether collection took minutes or several nights.

| Row | AMD Linux observations | Mac observations |
| --- | --- | --- |
| G15 | Log the refused load's memory requirement, available memory, exit and error. Log each admission attempt under pressure, including missing responses as status zero. Capture three watchdog cycles with both engine PIDs, kill signal, health status, maximum heartbeat gap, minimum available host memory and both pool sizes before load and after release. | Exercise both over-cap load and over-budget KV. Capture the engine PID, all killed PIDs, a desktop round-trip exit, free bytes before/after, replacement PID and health status for each attempt. Record resident bytes at the start and end of an hour of serving. |
| G16 | Capture the signal and target PID while requests are active, then the first successful models response and its PID. Record the service manager's enablement output. | Record the power controller cutting power and the boot identity on either side. Record FileVault, console session, automatic login, unlock count and the models response after power returns. The Mac gate also times its own engine kill. |
| G19 | Sample engine start identity, cumulative generated tokens and concurrent streams throughout idle and multi-stream serving. | Collect the same counters under the serving workload, plus measured step time and thermal state for the thermal hour. The raw probe output retains the measured drift. |
| G20 | Use three slice-1 candidate nights and at least five same-image GB10 reference nights. Preserve the native grading reports, all per-call schema-parser exits and the structured-output server suite's JUnit report. | Retain the completed slice's paired native grading reports for the candidate and GB10 reference. |

Use at most two minutes between soak samples, including the first and last
sample of the eight-hour window. Each G20 night record identifies its run,
role, serving build and platform, harness, image digest, checkpoint and
actual start and end (`started` and `at`). A `grading`, `call_log` or `junit`
link carries a path relative to the journal directory and the SHA-256 of
the closed file. Include a line with `parse_exit` for every attempted call in
the schema parser's log. Capture these links and identities from the run
that produced the files. The per-row field names and worked fixtures are in
`tests/test_node_gate_probes_long.py`.

To diagnose an unreadable observation, invoke the row executable directly,
for example `scripts/node_gate_probes/G19.sh`, with the trial environment set.
