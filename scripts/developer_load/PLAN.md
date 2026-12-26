# Measurement night, all times UTC

Run on the single booked Spark from December 31 at 20:00 to January 1 at 08:00. Reuse the earlier seats kit's snapshot and restore criteria: original server and gate IDs, image, argv, active memory guard, sparse head and a successful answer. This run uses the resident release server. A different model, image or set of weights cancels admission. The worker starts no alternate server and changes no capacity settings. Disk space, the dedicated outlet and its read-only URL must be ready before admission.

| Time | Work and evidence |
|---|---|
| 20:00–20:20 | Confirm the booking, release of the preceding counted run and exclusive GPU locks. Check no foreign clients, pressure events or other GPU work. Verify the sealed MANIFEST and the released default image, main weights, drafter, sparse head and launch settings against the release. Save the original service facts and immutable run identity. |
| 20:20–20:35 | Check model health with one short request. Verify the meter label matches its device ID and only the supply is behind the meter. Wait for drained queues and thermal settling. |
| 20:35–21:40 | Loaded idle. Collect one complete hour plus both endpoints; use remaining minutes to check the journal. Nothing submits inference during this window. |
| 21:40–22:50 | One replaying client. Warm first, then sample a full hour while it repeatedly replays the six requests. Save the load journal. |
| 22:50–00:00 | Six replaying clients. Repeat the same hour protocol on the same outlet. |
| 00:00–05:45 | Run the complete paired curve. Two rounds include 20 solo controls and ten concurrent groups. Each measured session has five scored requests. The first request of every session warms its fresh prefix. Keep clocks and raw records. |
| 05:45–06:30 | Time reserve for draining and verifying completeness. A failed phase keeps its original evidence. Rerun a complete phase only in a fresh attempt and only if enough time remains to meet the hard stop. Do not mix attempts. |
| 06:30–07:10 | Hard stop for new work. Terminate only this run's client unit, drain its requests, verify both production containers and memory guard. If the original container stopped, restart only the snapshotted ID using the booked maintenance authority and allow it to warm. Verify original image, argv, model and a real answer. Stop and escalate if original identities cannot be restored. |
| 07:10–07:40 | Recapture facts, compare byte for byte, verify allocator/queue idle and return both locks. Archive the raw journals and compute the final tables. |
| 07:40–08:00 | Recovery margin. Report service identity, restoration time and lock release before the booking expires. |

## Commands

From the sealed kit directory set SERVER, METER (base URLs), CORPUS (private sessions.json), IDENTITY (a new read-only rig.json) and OUT (a fresh private result directory). Keep meter access on the trusted measurement network. Check the unit's clock is synchronized. Run the sampler and replay from a single client host so all monotonic timestamps share one clock. Store both service snapshots from the Spark.

Use the release record to set these JSON fields in rig.json: kit_head (the reviewed forty-digit product commit), release, machine ("DGX Spark"), model (actual served ID), image_sha256, weights_sha256, drafter_sha256, sparse_sha256, corpus_sha256, meter_id, launch_argv, sessions, batch, open_utc and close_utc (Unix seconds for the booked 12-hour window). Use the SHA-256 of the release file manifest for a multi-file weight set. Save the actual verified manifests beside the identity. Record outlet photograph/serial, circuit contents, firmware and meter accuracy in the private evidence directory. Keep timestamped health, guard, occupancy and system event logs for the entire window. A competing client or changed identity voids the attempt.

Run each command in its scheduled block inside a bounded unit whose collection deadline is 06:30. Keep an independent 06:30 cleanup timer. A nonzero phase status or vanished client aborts collection and starts recovery. After any interruption preserve the whole attempt directory; a fresh complete attempt gets a separate directory.

```bash
set -euo pipefail
umask 077
mkdir -p "$OUT"
sha256sum --strict -c RULE.sha256
bash snapshot.sh > "$OUT/before.tmp"
mv "$OUT/before.tmp" "$OUT/before.txt"
args=(--server "$SERVER" --corpus "$CORPUS" --identity "$IDENTITY" --out "$OUT")
python3 run.py idle "${args[@]}" --meter "$METER"
python3 run.py one "${args[@]}" --meter "$METER"
python3 run.py several "${args[@]}" --meter "$METER"
python3 run.py curve "${args[@]}"
# After the original production server is healthy, including a real short answer:
bash snapshot.sh > "$OUT/after.tmp"
mv "$OUT/after.tmp" "$OUT/after.txt"
python3 run.py report --identity "$IDENTITY" --out "$OUT" > "$OUT/table.tmp"
mv "$OUT/table.tmp" "$OUT/table.json"
```

The cost editor reads developers, each level's rows, the three means and sampled peaks, and annual office/continuous kWh for single and shared loads. For a ten-person team use ceiling(10/developers) and state how the duty cycle applies to each box. The paper's tariff conversion cites the US and EU average, year, units, currency and exchange-rate source. EU pricing is due January 4. Retain the measured kWh independently of prices.
