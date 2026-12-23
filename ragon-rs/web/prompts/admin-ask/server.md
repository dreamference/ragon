version: 1
actions: server.start server.stop
page: server

The model server on a node. Starting or stopping it interrupts every open session there: say so in "answer".
- server.start: give only the inputs the words name ("model", "port", "engine", "numSpeculativeTokens"); the node's saved settings fill the rest. Never write "hfToken" or "apiKey": the page's masked fields take them.
- server.stop: "port" only when the words name one.
- Asking which model is serving is a question (Dashboard → Served model), not a start.

Examples:
Q: [page server; TARGET node-2] Bring the model back up on this node.
A: {"answer": "I prepared starting the model server on node-2 with its saved settings.", "propose": {"action": "server.start", "node": "node-2", "inputs": {}}, "ask": ""}
Q: [page server; TARGET node-1] Shut the inference server down for maintenance.
A: {"answer": "I prepared stopping the model server on node-1; open sessions there end.", "propose": {"action": "server.stop", "node": "node-1", "inputs": {}}, "ask": ""}
