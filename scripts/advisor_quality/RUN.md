# How to run the quality run of the packed pair

The rule is [RULE.md](RULE.md). Three programs do the work: `run.py` on the controlling Linux host drives, `stage.py` on each Windows box runs one half, `verdict.py` judges. `records.py` is the one reader of the records.

## 1. The kit folder

One folder holds the programs of this directory and:

| File | What |
|---|---|
| `gate.jsonl`, `night.jsonl` | the questions as token ids, made by `prepare.py` |
| `refs/gate.jsonl`, `refs/night.jsonl` | the recorded answers of the 16-bit DGX Spark pair |
| `refs/rented.jsonl.gz`, `refs/prompts.jsonl`, `refs/gold.json` | the two providers' answers, the gate's questions, the right answers of the night |
| `refs/more/*.jsonl` | later Spark answers (section 5) |
| `compare.py`, `tokenizer.json` | the engine's comparison and the model's tokenizer |
| `MANIFEST` | SHA-256 of every file above; `run.py` starts nothing and `verdict.py` says FAIL when one differs |
| `boxes.json` | written on the day, see section 2; its hash is kept with each block |

`prepare.py PROMPTS TOKENIZER REFERENCE OUT --max-new low=2048 high=4096` refuses to write a file when a prompt is not the recorded one, token for token. After an addition to `refs/more`, add its line to `MANIFEST`.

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
4. `typeperf` with the exact counters above prints three numbers a line. Its counter names follow the language of Windows, and `ADAPTER` is the AMD adapter's own instance (`typeperf -qx "GPU Adapter Memory"` lists them): a second adapter gives a fourth column, and `verdict.py` then says so.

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

- Each block takes both lane locks, runs at most 55 minutes, gives them back and pauses 150 seconds. Blocks start only between 20:00 and 08:00 UTC and only when a whole hold fits. After exit code 75 give the same command again, also the next night: nothing that is answered is asked twice.
- `verdict.py` needs the Python package `tokenizers`. Until all is there it says OPEN, with the number of answers, the speed and the hours that are left. It never shows how many are right before the last pair.

## 4. When something breaks

| What is seen | What to do |
|---|---|
| `did not arrive whole`, or OPEN with `is not taken` | `run.py fetch BLOCK` copies the records again |
| the controlling host stopped during a block | wait a minute after the program has ended on both boxes, then `run.py unlock BLOCK` and `run.py fetch BLOCK`; the block's answers do not count and are asked again |
| `stage 0 refused` | the box has too little memory free; nothing is lost |
| `stage 0 error` with the link lost | the next block goes on |
| a line `WRONG` | the set has failed. Keep the folder; a new run is a new kit folder with new records |

## 5. The Spark answers that are missing

The night has recorded answers for the first 385 questions. Questions 386 to 600 (215 answers) are missing, and without them the night stays OPEN. They come from the program of the recorded answers and from no other build:

- program `ragon-glm53-pair`, SHA-256 `8765b6d56c9561932af9669fbc8fc1525b35b445cde7b52d620135548795ec74`, the 16-bit checkpoint of the recorded rows (digest `306f8e018eae07cb`);
- questions: the last 225 lines of the night's item file, so that ten recorded ones are repeated.

```sh
# back half, on the second DGX Spark
./ragon-glm53-pair --ckpt CKPT --stage 1 --layers 24-44 --listen PORT --link-key KEY --link-peers PEERS
# front half, on the first one; the same command goes on after a stop
./ragon-glm53-pair --ckpt CKPT --stage 0 --layers 0-23 --peer ADDRESS:PORT --link-key KEY --link-peers PEERS \
  --prompts items-376-600.jsonl --tokenizer tokenizer.json --efforts high --max-new 2048 --max-seconds 2700 --out more.jsonl
```

At the pace of the recorded ones (40 seconds each) this is 2.5 hours of answers: 4 holds. Put the file into `refs/more/`.
