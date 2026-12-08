# Ask benchmark: SimpleQA Verified

Developer notes for the non-coding benchmark of 0.9.11, "answering users' questions about anything". The runner is `scripts/ask_benchmark/simpleqa_verified.py`.

## The benchmark

SimpleQA Verified (Google DeepMind and Google Research, arXiv 2509.07968): the cleaned 1,000-question version of OpenAI's SimpleQA, short factual questions with one checkable answer. Data: `google/simpleqa-verified` on Hugging Face, **MIT licence**, pinned to one commit and one SHA-256 in the runner (the run refuses a different file). Each question is graded by an LLM autorater as correct, incorrect or not attempted; the headline is **F1**, the harmonic mean of "correct" and "accuracy given attempted". We invent no questions and no grading rule. GAIA is planned for 1.0; nothing is built for it yet.

## The official protocol, and where ours differs

- **Grader prompt**: the paper's Appendix A prompt, stored unchanged in `simpleqa_verified_grader_prompt.txt` (the copy of the paper's HTML, not the Kaggle starter notebook, which this job could not open; it may differ in blank lines).
- **Official grader model**: `gpt-4.1-2025-04-14`, which cannot run offline. Two graders are supported, `--grader served openai`: the served model with the official prompt (offline, the default), and the official model through an OpenAI account (`OPENAI_API_KEY`), a measurement-only step on a sample. The runner prints the agreement of the two on the questions graded by both. Recommendation: grade everything with the served model, grade a 200-question sample with the official grader, report both and the agreement; the official-grader score is the one to compare with published numbers.
- **Tools**: the benchmark is defined **without tools**; the paper says that with search "near perfect performance" results and that it measures parametric knowledge only. Ragon's Ask uses its web search, so the two columns are:
    - `--column airgapped` (needs `/airgapped on`): no web search; the nearest to the official protocol, comparable with the published table, labelled "no web search".
    - `--column web` (needs `/airgapped off`): the product as used; **not comparable with the published scores**, reported beside the first as "Ask with web search". Answers that name the benchmark's hosts are flagged `leak`; answers that cite a golden URL are flagged `cites_golden` (normal when search works, reported as a count).
- **Route**: every question goes through `ragon web ask` (a thread on a running `ragon web`, the route a browser tab uses), not a bare completion. Sampling is the product's, not temperature 0; grading is at temperature 0. `--limit N` draws a reproducible subset (`random.Random(0)`) for a smoke test: not the benchmark's rule, never a reported score.
- Resumable: results append to `results-<column>.jsonl`; a rerun skips the question ids already there. `--summary DIR` prints the table.

## Published scores to compare with (the paper, no tools, F1 / accuracy given attempted)

Gemini 2.5 Pro 55.6 / 55.9; GPT-5 52.3 / 53.8; o3 51.9 / 52.0; GPT-4.1 39.9 / 40.1; GPT-4o 34.9 / 35.5; DeepSeek R1 (0528) 33.3 / 33.9; Claude Opus 4 28.3 / 54.1; Gemini 2.5 Flash 28.2 / 28.7; Claude Sonnet 4 18.7 / 36.9. Newer models appear on the Kaggle leaderboard.

## Running it

```bash
.venv/bin/python scripts/ask_benchmark/simpleqa_verified.py --column airgapped --out RUN_DIR      # all 1000
.venv/bin/python scripts/ask_benchmark/simpleqa_verified.py --column web --out RUN_DIR
.venv/bin/python scripts/ask_benchmark/simpleqa_verified.py --column web --limit 200 --grader openai --out RUN_DIR   # official grader sample
```

A question takes about 20 s with search, so a column is several hours; it needs the model server and `ragon web` up and is not a GPU-exclusive job. Release gate: no column's F1 may fall more than the sampling spread (about three points at 1,000 questions) below the previous release's baseline.
