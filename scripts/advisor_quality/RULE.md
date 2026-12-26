# The rule for the packed weights on the Windows pair

Written before the first answer of the Windows pair. Two sets, one pack, one program. The pack becomes the default only when both sets say PASS.

## 1. The gate: 120 answers

- 60 questions, each at low and at high effort, limits 2,048 and 4,096 tokens, greedy, without drafts. The count of each effort is checked in the reference, in the questions and in the answers given: 60 and 60, not only 120.
- **Token-equal answers cannot be asked of packed weights.** The pack rounds the weights, so every row of logits differs a little, and one close choice changes the rest of an answer. Measured on the DGX Spark pair with 8-bit storage, which changes less than this pack does: 30 of 120 and 2 of 385 answers had the same tokens, and no answer had the same digests. The number of equal answers is printed and not judged.
- So the gate is the one that judged those 8-bit weights: the engine's `compare.py --cross-provider` on the same 120 questions, against the recorded answers of two providers.
  - f1: no answer is missing or cut short.
  - f3x: answers that leave every reference without a near tie, at most 79.51 (the 16-bit pair: 66.00; 8-bit: 69.50).
  - f4x: of the n answers that part from the references at another place than the references part from each other, at most n/2 + 1.163 √n do so earlier (the 16-bit pair: 42 of 96; 8-bit: 48 of 100).
- PASS needs all three. The accepted request asks for "the same 120-answer gate" and gives no other number.

## 2. The night: 600 pairs

- 600 questions with one right answer each: 300 on what a piece of Python returns, 300 multiple-choice questions from computer science, engineering, mathematics and physics. High effort, greedy, at most 2,048 tokens. An answer is right or wrong by its last `ANSWER:` line; one that is cut or cannot be read is wrong.
- Each answer of the Windows pair is paired with the recorded answer of the DGX Spark pair with the 16-bit weights to the same prompt, token for token.
- **LOSS** if the one-sided exact McNemar test gives p <= 0.05. **PASS** if p > 0.05 and the net loss is at most 3 % of the pairs (18 of 600). **NOT CLEAR** if p > 0.05 and the net loss is larger. Only PASS makes the pack the default.
- **All 600 pairs, no earlier look.** Until then the verdict is OPEN and prints counts of answers, not of right ones. There is no second night with the same questions.

Why 600 and not the 200 or 385 of the Spark night. The chance that a pack passes, when this share of the pairs differs in right or wrong (`pytest tests/test_advisor_quality_run.py -k chances` works the table out again):

| Pairs | differing | no true loss | true loss 1 % | true loss 3 % | true loss 5 % |
|---|---|---|---|---|---|
| 200 | 6.2 % | 96 % | 89 % | 55 % | 12 % |
| 385 | 6.2 % (the Spark night: 24 of 385) | 97 % | 85 % | 28 % | 1 % |
| 465 | 6.2 % | 96 % | 83 % | 20 % | under 1 % |
| **600** | 6.2 % | 96 % | 79 % | 11 % | under 1 % |
| 600 | 8 % | 96 % | 82 % | 20 % | under 1 % |
| 600 | 10 % | 96 % | 84 % | 28 % | 1 % |

A 3 % margin therefore needs about 465 pairs before a true loss of 3 % is caught four times out of five. This pack stores more in 4 bits than the Spark night did, so more pairs may differ: 600 keeps the same strength up to 8 %.

## 3. Which answers count

1. **Whole or not at all.** Each box writes a list of its record files (bytes, lines, SHA-256) when its program has ended, and the list's own hash goes into the ledger. A block whose files do not match is not taken and the set stays OPEN until it is copied again.
2. **The same pack before and after.** Every file of the half is hashed against the manifest, and the manifest against the pin, before the first block and after the last. Each block also records names, sizes and times of the files at its start and its end. A block counts only between two good readings with the same names, sizes and times.
3. **The same program**, by its hash on both boxes before and after each block, with exactly the options of this kit.
4. **Every answer is one that was asked** in that block, for the prompt with the recorded hash, and the question that was sent is the sealed one, byte for byte; it has one digest for each token and an end that fits its length and limit; its times are positive and fit between question and answer.
5. **Repeats.** All of this is checked for every answer before a repeat is dropped, and a repeated question must get the same tokens and digests again.
6. **A load is seen only by the program's own line.** If the line does not come in time, the block has no answers and is asked again.
7. **A refusal for memory** (exit code 75 before the load) is no run and no fault. A lost link costs the running answer, which is asked again. Any other error, and a program that ends by itself at any other time, is a FAIL.
8. **A block name, a run and a hold are used once.** A started block without an end is a FAIL until its end is known. What a killed block left is listed as broken: its answers do not count, and are still compared with the repeats.
9. **Memory is sampled from before the load to the end.** A sample counts when all its numbers are finite and not negative; a line without them is a gap. A block with too few counted samples keeps the set OPEN. Peaks are reported, not judged.

Speed is reported without a minimum.

10. **More reference answers** may be added later. They come from the same program with the same options, and the new file repeats at least 10 recorded answers bit for bit, or the night is a FAIL. Every row of every reference file is checked for itself before it is paired: its question, its program and checkpoint, one digest for each token, its end, and no other row for the same question with other tokens.
11. **The sealed files only.** Questions, references, right answers and programs are the ones in `MANIFEST`; with any other or added reference file nothing is asked and the verdict is FAIL.
12. **Both sets together.** The night says PASS only when the gate, judged again at that moment with the same program and pack, says PASS. A LOSS of the night is said in any case.
13. **The ledger** is written line by line. A cut last line is a run that was interrupted: OPEN until it is mended. A damaged line before the last is a FAIL.

## 4. Time

Seconds of one set = its prompt tokens / prompt speed + its answer tokens / decode speed. The Windows speed is unknown until the first block; `verdict.py` then prints the hours that are left. With the pace of the 8-bit DGX Spark pair (13.8 tokens/s) the 600 answers take 4.8 h and the 120 take 0.8 h.

| Windows pair against that pace | answers | holds of 55 minutes (40 of them answers) | nights of 12 hours |
|---|---|---|---|
| equal | 5.6 h | 9 | 1 |
| 2 times slower | 11.3 h | 17 | 2 |
| 3 times slower | 16.9 h | 26 | 3 |

The pack readings come on top: three holds of about 6 minutes. The gate runs first: it is short, and a pack that fails it needs no night. The longest prompt has 31,331 tokens and must fit in one hold, so the pair must read at least 14 prompt tokens a second. A question that is cut twice, the second time as the first of its block, is named.

## Not measured

Several conversations at once, contexts over 32,000 tokens, agent tasks, drafts.
