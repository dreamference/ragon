# Ask benchmark: SimpleQA Verified

Developer notes for the non-coding benchmark of 0.9.11, "answering users' questions about anything". The runner is `scripts/ask_benchmark/simpleqa_verified.py`.

## The benchmark

SimpleQA Verified (Google DeepMind and Google Research, arXiv 2509.07968): the cleaned 1,000-question version of OpenAI's SimpleQA, short factual questions with one checkable answer. Data: `google/simpleqa-verified` on Hugging Face, **MIT licence**, pinned to one commit and one SHA-256 in the runner (the run refuses a different file). Each question is graded by an LLM autorater as correct, incorrect or not attempted; the headline is **F1**, the harmonic mean of "correct" and "accuracy given attempted". We invent no questions and no grading rule. GAIA is planned for 1.0; nothing is built for it yet.

## The official protocol, and where ours differs

- **Grader prompt**: the paper's Appendix A prompt, stored unchanged in `simpleqa_verified_grader_prompt.txt` (the copy of the paper's HTML, not the Kaggle starter notebook, which this job could not open; it may differ in blank lines).
- **Grading** (owner ruling 12-08): the benchmark ships its right answers, so grading is a comparison of the given answer with the right one, done by the **served model with the official prompt, unchanged**. No outside grader account. The published scores were graded by `gpt-4.1-2025-04-14`; ours is the served model, which is the one deviation from the official protocol, so the report states it beside every score.
- **Agreement check**: `--agree-export DIR` writes `agree-prompts.jsonl`, a fixed sample of 100 graded items (`random.Random(1)`) with their full grading prompts. A worker model grades each with the same prompt and returns `{"column", "id", "letter"}` lines (A, B or C); `--agree-import DIR FILE` stores them and prints "agreement served vs worker model: n/100". Report that figure beside the score.
- **Tools**: the benchmark is defined **without tools**; the paper says that with search "near perfect performance" results and that it measures parametric knowledge only. Ragon's Ask uses its web search, so the two columns are:
    - `--column airgapped` (needs `/airgapped on`): no web search; the nearest to the official protocol, comparable with the published table, labelled "no web search".
    - `--column web` (needs `/airgapped off`): the product as used; **not comparable with the published scores**, reported beside the first as "Ask with web search". Answers that name the benchmark's hosts are flagged `leak`; answers that cite a golden URL are flagged `cites_golden` (normal when search works, reported as a count).
- **Route**: every question goes through `ragon web ask` (a thread on a running `ragon web`, the route a browser tab uses), not a bare completion. Sampling is the product's, not temperature 0; grading is at temperature 0. `--limit N` draws a reproducible subset (`random.Random(0)`) for a smoke test: not the benchmark's rule, never a reported score.
- Resumable: results append to `results-<column>.jsonl`; a rerun skips the question ids already there. A question whose `ragon web ask` exits with an error is not recorded: the run exits 1 and a rerun asks it again (a timeout stays a recorded empty answer). `manifest.json` keeps each column's settings, and a resume with another `--limit` or `--ask-limit` is refused. `--agree-import` takes exactly one A, B or C for each exported answer. `--summary DIR` prints the table.

## Published scores to compare with (the paper, no tools, F1 / accuracy given attempted)

Published scores of other systems are WITHOUT web search unless their source says otherwise, so the web column is never compared with them as like for like; only the airgapped column is.

| System | F1 | Accuracy given attempted | Benchmark | Source |
|---|---|---|---|---|
| Gemini 2.5 Pro | 55.6 | 55.9 | SimpleQA Verified, 1,000 questions | [arXiv 2509.07968](https://arxiv.org/abs/2509.07968), read 2027-01-01 |
| GPT-5 | 52.3 | 53.8 | SimpleQA Verified, 1,000 questions | [arXiv 2509.07968](https://arxiv.org/abs/2509.07968), read 2027-01-01 |
| o3 | 51.9 | 52.0 | SimpleQA Verified, 1,000 questions | [arXiv 2509.07968](https://arxiv.org/abs/2509.07968), read 2027-01-01 |
| GPT-4.1 | 39.9 | 40.1 | SimpleQA Verified, 1,000 questions | [arXiv 2509.07968](https://arxiv.org/abs/2509.07968), read 2027-01-01 |
| GPT-4o | 34.9 | 35.5 | SimpleQA Verified, 1,000 questions | [arXiv 2509.07968](https://arxiv.org/abs/2509.07968), read 2027-01-01 |
| DeepSeek R1 (0528) | 33.3 | 33.9 | SimpleQA Verified, 1,000 questions | [arXiv 2509.07968](https://arxiv.org/abs/2509.07968), read 2027-01-01 |
| Claude Opus 4 | 28.3 | 54.1 | SimpleQA Verified, 1,000 questions | [arXiv 2509.07968](https://arxiv.org/abs/2509.07968), read 2027-01-01 |
| Gemini 2.5 Flash | 28.2 | 28.7 | SimpleQA Verified, 1,000 questions | [arXiv 2509.07968](https://arxiv.org/abs/2509.07968), read 2027-01-01 |
| Claude Sonnet 4 | 18.7 | 36.9 | SimpleQA Verified, 1,000 questions | [arXiv 2509.07968](https://arxiv.org/abs/2509.07968), read 2027-01-01 |
| Ragon, airgapped (our measurement, graded by the served model) | 17.8 | 19.0 | SimpleQA Verified, 1,000 questions | [First baseline](#first-baseline-the-production-model-served-model-grader) |

The hosted-model figures come from their publishers. We did not measure them. Newer models appear on the Kaggle leaderboard.

## The local store and the grading cache

The question set with its right answers is stored **once** in `~/.local/share/dreamference/ask-benchmark/simpleqa-verified/` (`--store` changes it): `simpleqa_verified.csv`, `grader_prompt.txt` (both read-only) and `checksums.json`. `--install-data [CSV]` is the only command that can touch the network (it downloads the pinned commit, or copies a local CSV offline); either way the bytes must match the pinned SHA-256. Every run reads only the store, checks the checksums and is fully offline. Gradings are cached in `grades.jsonl` in the store, keyed by the grader model and the full filled prompt (question, right answer, given answer), so an identical answer is never graded twice, within a run or across runs and columns.

## Running it

```bash
.venv/bin/python scripts/ask_benchmark/simpleqa_verified.py --install-data      # once
.venv/bin/python scripts/ask_benchmark/simpleqa_verified.py --column airgapped --out RUN_DIR      # all 1000
.venv/bin/python scripts/ask_benchmark/simpleqa_verified.py --column web --out RUN_DIR
.venv/bin/python scripts/ask_benchmark/simpleqa_verified.py --column web --limit 200 --out RUN_DIR   # 200-question smoke test, not a score
.venv/bin/python scripts/ask_benchmark/simpleqa_verified.py --agree-export RUN_DIR        # then --agree-import RUN_DIR worker.jsonl
```

A question takes about 17 s without search and 20 to 60 s with it, so a column is several hours (the web column more than ten); it needs the model server and `ragon web` up and is not a GPU-exclusive job. Release gate: no column's F1 may fall more than the sampling spread (about three points at 1,000 questions) below the previous release's baseline.

Run the two columns one after the other and stop the first column's `ragon web` server (and its `app-server`) before starting the second: the second server reuses a running app-server, which keeps the first column's `/airgapped on`, so the "web" answers say web access is off (this happened in the first baseline, whose web column was discarded).

## First baseline (the production model, served-model grader)

| column | n | correct | incorrect | not attempted | accuracy given attempted | F1 |
|---|---|---|---|---|---|---|
| airgapped (no search) | 1000 | 16.7 | 71.0 | 12.3 | 19.0 | 17.8 |
| airgapped, the 991 questions the web column answered | 991 | 16.6 | 70.9 | 12.4 | 19.0 | 17.8 |
| web (search on), answered questions only | 991 | 90.0 | 8.9 | 1.1 | 91.0 | 90.5 |
| web (search on), all 1000, timeouts counted as not attempted | 1000 | 89.2 | 8.8 | 2.0 | 91.0 | 90.1 |

The grader agreement with a second (worker) model on a fixed 100-answer sample is 92 of 100. The web column is **complete**: all 1,000 questions were asked, with a retry of the unanswered ones, and 991 have an answer. 9 still timed out at the 600 s limit (the model searched and read pages for more than ten minutes). Timeouts are empty answers; the answered-only row leaves them out, the all-1000 row counts them as not attempted. The sampling spread at this size is about two points. The airgapped F1 of 17.8 (no web search) stands beside the published scores in the table above, with the caveat that the grader differs from the official one. The published scores are without web search; the web row is not like for like with them.

What search adds: accuracy given attempted rises from 19 to 91 points and F1 from 18 to 90, in line with the paper's finding that the benchmark is nearly solved with tools. 638 of the 991 web answers cite a golden-answer URL, against a small share without search. The web column measures the product as used and is not comparable with published no-tools scores.

Proposed release-gate rule: report both columns, gate each on its own previous baseline, and fail a release when either F1 falls more than three points (the airgapped column at n=1,000; the web column at n=1,000 with timeouts counted as not attempted, with a per-question limit of 600 s and a timeout count reported beside it) below the previous release.
