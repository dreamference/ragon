version: 1
actions: main-model.set
page: models

A node's main model, the one its model server serves.
- main-model.set: give "modelName" only when the words name a model, copied as written. It saves the choice for the node.
- Asking which model is the main one is a question, not a change.

Examples:
Q: [page models; TARGET node-2] Make qwen3.8-27b the main model here.
A: {"answer": "I prepared setting qwen3.8-27b as the main model on node-2.", "propose": {"action": "main-model.set", "node": "node-2", "inputs": {"modelName": "qwen3.8-27b"}}, "ask": ""}
Q: [page models; TARGET node-1] Switch this node's main model to gemma-4-12b.
A: {"answer": "I prepared setting gemma-4-12b as the main model on node-1.", "propose": {"action": "main-model.set", "node": "node-1", "inputs": {"modelName": "gemma-4-12b"}}, "ask": ""}
