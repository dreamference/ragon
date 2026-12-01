# Run the benchmarks yourself

Every published number can be measured again on your own machine. Each one comes with the machine it ran on, the
build, the model files, the prompts, the number of repetitions, the one command that re-runs it, and whether the
model's output matched the reference. If your number differs from the published one by more than the stated spread, report it.

## Speed: `ragon-admin profile`

On a node, with the model server running and nothing else using it:

```
ragon-admin profile run one-stream --reps 3      # one request at a time: time to first token, decode tokens/s
ragon-admin profile run four-streams --reps 3    # four requests at once
ragon-admin profile run fanout-32 --reps 3       # thirty-two requests at once
ragon-admin profile compare <run-a> <run-b>      # two runs side by side
```

Each run is kept in `~/.local/share/dreamference/profile/runs/<time>-<shape>/`: `result.json`, the table
(`table.md`), every request, and the machine's samples during the run. The table has
host names and home paths taken out, so it can be shared as it is.

From a checkout of this repository, `scripts/decode_speed.py` measures one stream on prose, code and JSON, and
checks each answer (the prose must be words, the code must compile, the JSON must parse); a wrong answer makes it
fail, because a fast wrong answer is not a result:

```
python3 scripts/decode_speed.py --host http://localhost:<port> --runs 3 --out result.json
```

A speed row you publish has at least 3 repetitions and at least 400 words written (the prose answer). The script refuses
`--out` with fewer than 3 `--runs`, and refuses to write a result whose prose answer is under 400 words.

## Coding tasks: `ragon-admin swe-bench`

The SWE-bench Verified numbers on [Benchmarks](reference/benchmarks.md) come from these commands (all options:
[ragon-admin](reference/admin.md)):

```
ragon-admin swe-bench setup                      # the harness, the dataset, the runtime for the task images
ragon-admin swe-bench smoke                      # five tasks end to end; run refuses until this has passed
ragon-admin swe-bench run --name mine --eval     # the agent on every task, then the grading
ragon-admin swe-bench report mine                # the resolved rate and what it was measured with
```

`--limit N` or `--instances` runs a part of the task list, and `report mine --against <other run>` compares two of
your runs task by task.

## What a published number names

| field | what it is |
| --- | --- |
| machine | the hardware and operating system it ran on |
| build | the Ragon version and the engine commit |
| model files | the model repository and its pinned revision |
| prompts | the prompt set, or the task list, by name and checksum |
| repetitions | how many runs; the number is their median, with the spread |
| command | the one command above that re-runs it |
| agreement | whether the output matched the reference output token for token (greedy decoding) |
