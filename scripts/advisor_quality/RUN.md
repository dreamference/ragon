# How to run the quality run of the packed pair

The rule is [RULE.md](RULE.md). Three programs do the work: `run.py` on the controlling Linux host drives, `stage.py` on each Windows box runs one half, `verdict.py` judges. `records.py` is the one reader of the records. The missing reference answers have their own two, `spark.py` and `spark_box.py` (section 5).

## 1. The kit folder

One folder holds the programs of this directory and:

| File | What |
|---|---|
| `gate.jsonl`, `night.jsonl` | the questions as token ids, made by `prepare.py` |
| `refs/gate.jsonl`, `refs/night.jsonl` | the recorded answers of the 16-bit DGX Spark pair |
| `refs/rented.jsonl.gz`, `refs/prompts.jsonl`, `refs/gold.json` | the two providers' answers, the gate's questions, the right answers of the night |
| `refs/more/*.jsonl` | later Spark answers (section 5) |
| `spark/` | the program of the recorded answers and the questions for section 5 |
| `compare.py`, `tokenizer.json` | the engine's comparison and the model's tokenizer |
| `MANIFEST` | SHA-256 of every file above; `run.py` starts nothing and `verdict.py` says FAIL when one differs |
| `boxes.json` | written on the day, see section 2; its hash is kept with each block |

`prepare.py PROMPTS TOKENIZER REFERENCE OUT --max-new low=2048 high=4096` refuses to write a file when a prompt is not the recorded one, token for token. `spark.py add` puts later answers into `refs/more` and their line into `MANIFEST`.

## 2. The boxes

`boxes.json`, stage 0 (front half) first:

```json
{"program": "SHA-256 of ragon-advisor-packed.exe",
 "address": "ADDRESS-OF-STAGE-1:PORT",
 "boxes": [{"ssh": "SSH-NAME", "python": "python", "folder": "C:/advisor-quality",
            "engine": "C:/.../ragon-advisor-packed.exe", "pack": "C:/.../half0",
            "key": "C:/.../link.key", "peers": "C:/.../link.peers",
            "path": ["C:/.../hip/bin"], "lock": "C:/lane-lock/BOX",
            "sampler": ["typeperf", "\\GPU Adapter Memory(ADAPTER)\\Dedicated Usage",
                        "\\Memory\\Committed Bytes", "\\Memory\\Available MBytes", "-si", "2"]}]}
```

Before the first block, on each box:

1. 96 GiB of memory set aside for the GPU, and the fixed page file that the program asks for.
2. The same program on both, its own half of the pack, the link key and the peers file. Port open for the other box only.
3. The folder of `boxes.json` exists. Python 3.11 or later is on the box; no packages are needed.
4. The SSH session permits its local lease owner to start outside the session job. Acquisition fails if Windows refuses this. The owner places the worker in a dedicated Windows Job Object before allowing it to start the engine or sampler. The controlling kit records each acquisition in its local `.leases` folder before contacting either box. Give `run.py unlock NAME` from that kit to request early release.
5. `typeperf` with the exact counters above prints three numbers a line. Its counter names follow the language of Windows, and `ADAPTER` is the AMD adapter's own instance (`typeperf -qx "GPU Adapter Memory"` lists them): a second adapter gives a fourth column, and `verdict.py` then says so.

**Not proven yet:** `stage.py` has run on Linux only, with a stand-in program that prints the real one's lines; only its `pack` command has read the real pack (both halves whole, 1,359 and 1,348 files, 6 minutes with both on one disk). The first block on Windows is therefore a trial of the kit too: use `run.py block gate-1 gate` and look at `verdict.py gate` before `run.py loop`.

## 3. The run

```sh
python3 run.py ship
python3 run.py pack before      # both halves, file by file
python3 run.py loop gate
python3 run.py pack after-gate
python3 verdict.py gate         # PASS before the night starts
python3 run.py loop night
python3 run.py pack after-night
python3 verdict.py night
```

- Each block takes both lane locks and gives them back 55 minutes after the first one at the latest, whatever hangs. Each box also ends the program by the age of its own lock and gives that lock back itself, so a dead host or network does not keep a lane. Then the pause of 150 seconds.
- No block starts while the last reading of the pack was bad or a record has a fault; it is said which. Blocks start only between 20:00 and 08:00 UTC and only when a whole hold fits. After exit code 75 give the same command again, also the next night: nothing that is answered is asked twice.
- `verdict.py` needs the Python package `tokenizers`. Until all is there it says OPEN, with the number of answers, the speed and the hours that are left. It never shows how many are right before the last pair.

## 4. When something breaks

| What is seen | What to do |
|---|---|
| `did not arrive whole`, or OPEN with `is not taken` | `run.py fetch BLOCK` copies the records again |
| the controlling host stopped during a block | nothing at once: the boxes end the block and give their locks back by themselves. Then `run.py fetch BLOCK`. The block counts like any other when both boxes ended it whole; the answers of a program that was killed do not count and are asked again |
| OPEN with `ledger.jsonl` and a cut last line | `run.py mend` moves the cut line to `records/ledger.torn`. A damaged line in the middle is a FAIL and is not mended |
| `the last reading of the pack` was bad | repair the pack, then `run.py pack TAG` again |
| `stage 0 refused` | the box has too little memory free; nothing is lost |
| `stage 0 error` with the link lost | the next block goes on |
| a line `WRONG` | the set has failed. Keep the folder; a new run is a new kit folder with new records |

## 5. The Spark answers that are missing

The night has recorded answers for the first 385 questions. Questions 386 to 600 (215 answers) are missing, and without them the night stays OPEN. They come from the program of the recorded answers and from no other build:

- program `ragon-glm53-pair`, SHA-256 `8765b6d56c9561932af9669fbc8fc1525b35b445cde7b52d620135548795ec74`, the 16-bit checkpoint of the recorded rows (digest `306f8e018eae07cb`);
- questions: the last 225 lines of the night's item file, so that ten recorded ones are repeated.

One command drives both boxes. `spark.py` runs on the controlling host; `spark_box.py` does the work on each box and `prod.sh` stops and starts its model server. Never start the program by hand: it has no end of its own on the back half, takes no lock, and does not say so when the disk is full.

`spark/ragon-glm53-pair` is the program (a sealed file). `spark.json` is written on the day, stage 0 (front half) first:

```json
{"address": "ADDRESS-OF-STAGE-1:PORT",
 "boxes": [{"ssh": "SSH-NAME-0", "folder": "/home/.../quality", "ckpt": "/.../checkpoint", "server": true},
           {"ssh": "SSH-NAME-1", "folder": "/home/.../quality", "ckpt": "/.../checkpoint", "server": true}]}
```

`"server": false` is for a box whose model server is known to be stopped before the run; it is then left stopped.

```sh
python3 spark.py ship                     # files and link keys; says what a box lacks
python3 spark.py run 2026-12-27T08:00Z    # holds until all is there or the booking ends
python3 spark.py add                      # refs/more/spark-376-600.jsonl and its line in MANIFEST
```

If reference installation is interrupted, repeat `python3 spark.py add`. It finishes the recorded manifest update. A simultaneous writer to the same kit returns 75.

**One hold** is planned for 58 minutes from the first GPU lock on, or until the booking ends if that is sooner. The work ends 15 minutes before that, and those are kept for the way back: it took 6 minutes as a rule and 12 once. The lock is not given back to keep the time: a server that starts slower than ever before keeps it longer, 40 minutes at most. Between two holds are 150 seconds. In a hold:

1. Stage 1, then stage 0 takes the GPU lock of its box. Each box ends its work by its own clock; it needs no word from here for that.
2. Nobody may use the model servers and both must answer; else nothing is stopped and the hold is tried again after the pause.
3. Both servers stop, stage 1 loads and listens, stage 0 loads and answers. The ten repeated questions come first.
4. After each answer the box looks for the whole row in its file. A row that is missing or cut (a full disk) ends the hold at once. The row comes here, is checked like the recorded ones and is kept in `spark/answers.jsonl`; one that is not the recorded program's, or a repeat with other tokens or digests, ends the run with `WRONG`.
5. At the end, whatever the reason, the program is ended, the model server is started and asked, and only then the lock goes. If the server does not answer after four tries, the lock goes too, the run ends and says `A MODEL SERVER IS NOT BACK`.

Each local recovery owner restores its server when the guard or worker dies, and when the worker receives no heartbeat for 90 seconds. A question that is cut is asked again in the next hold; an answer that is here is never asked again.

**Time.** The recorded answers took 40 seconds each, the longest 229 (2,048 tokens). A hold has about 38 minutes for answers, about 57 of them. The 225 answers take 2.5 hours: 4 holds if all goes well, so book 5 (5 hours). If every answer had all 2,048 tokens, a hold would give 10 and the run would take 23 holds, 23 hours: more than one night.

Exit code 0: done. 75: the booking had no room for more; give the command again in the next one. 1: look at the last lines, also in `spark/log.txt`:

| What is said | What to do |
|---|---|
| `A MODEL SERVER IS NOT BACK`, or `a hold left its model server stopped` | `python3 spark.py restore`; it waits for the lock, and says for each box whether the server answers |
| `two holds in a row failed or gave nothing` | the lines above say why; after the repair give `run` again |
| `was answered and is not whole in the file` | make room on the disk of stage 0 |
| `WRONG` | nothing more is asked. The box does not run the recorded program or checkpoint; the answers cannot be used. The first rejection stays in `spark/rejected.txt` and also bars `add`. Keep the rejected kit for diagnosis |

Each box has a separate recovery owner that holds the GPU lock while its guard and worker run. It restores service even when both disappear together. A reboot or loss of the recovery owner leaves the hold marker on disk. Run `spark.py restore` after the box returns. A failed restore also leaves the marker and bars a new booking until explicit recovery succeeds.

**Not proven yet:** all ends above were rehearsed on Linux with stand-ins for ssh, Docker, the node's command and the program (`tests/test_advisor_quality_spark.py`), not on a real pair.
