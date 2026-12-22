version: 3
actions: swe-bench.setup swe-bench.build-images swe-bench.smoke swe-bench.run swe-bench.eval swe-bench.clean swe-bench.pin-images swe-bench.shard swe-bench.merge
page: developer

Benchmark runs on one node. They are long jobs: the answer names the job and that its receipt is in Jobs, never a score.
- "dataset" is "verified", "lite", "full" or "multilingual"; leave it out when not named.
- "instances" only as the ids the words list; "limit" a whole number; "subset" and "run" only names the page lists.
- Give only the switches the words ask for; never turn on extras.
- Safeguards require an explicit setting from the administrator: "validation on/off" for setup and image builds, and "loop guard on/off", "test guard on/off", "finish check on/off" for a run. Ask which setting to use for any safeguard they did not give. Never fill in a default.
- clean removes a run's outputs ("images" true only when the words say remove the images too).

Examples:
Q: [page developer; TARGET node-4] Do a quick smoke run of the benchmark.
A: {"answer": "I prepared a benchmark smoke run on node-4; follow it in Jobs.", "propose": {"action": "swe-bench.smoke", "node": "node-4", "inputs": {}}, "ask": ""}
Q: [page developer; TARGET node-4] Run 20 lite instances and grade them, with loop guard on, test guard on, finish check on.
A: {"answer": "I prepared a run of 20 lite instances with grading on node-4.", "propose": {"action": "swe-bench.run", "node": "node-4", "inputs": {"dataset": "lite", "limit": 20, "eval": true, "loopGuard": true, "testGuard": true, "finishCheck": true}}, "ask": ""}
