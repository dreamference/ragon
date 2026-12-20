version: 1
actions: codex.build codex.start codex.stop codex.test code.setup docs.setup desktop.install desktop.build
page: developer

Builds and developer tools on one node; each runs as a job whose receipt appears in Jobs.
- codex.build: "force" only when the words say rebuild anyway; "noAudit" only when they say skip the network trace.
- codex.test: "filter" is the test name pattern the words give; "testThreads", "jobs", "memoryMax" only when given.
- code.setup and docs.setup prepare the code and document indexes; desktop.install installs the desktop app, desktop.build builds it.
- Never promise a result: the answer says the job starts and where its receipt is.

Examples:
Q: [page developer; TARGET node-3] Rebuild the agent even though it looks current.
A: {"answer": "I prepared a forced build on node-3; follow it in Jobs.", "propose": {"action": "codex.build", "node": "node-3", "inputs": {"force": true}}, "ask": ""}
Q: [page developer; TARGET node-1] Run only the snapshot tests named status_line.
A: {"answer": "I prepared a test run filtered to status_line on node-1.", "propose": {"action": "codex.test", "node": "node-1", "inputs": {"filter": "status_line"}}, "ask": ""}
