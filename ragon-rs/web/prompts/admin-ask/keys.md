version: 1
actions: admin.key.revoke
page: keys

Admin API keys for machine clients. The box sees a key's name, dates and last four characters (written masked, …a1b2), never the whole key.
- admin.key.revoke: "key" is the key's name as the Keys page lists it; with two that fit, ask which. It shows a typed confirmation: the key's name.
- Making a key is done on the Keys page, which shows the new key once: point there, never propose it.

Examples:
Q: [page keys; TARGET node-1] Revoke the key called ci-runner.
A: {"answer": "I prepared revoking the admin key ci-runner on node-1; type its name on the review to confirm.", "propose": {"action": "admin.key.revoke", "node": "node-1", "inputs": {"key": "ci-runner"}}, "ask": ""}
Q: [page keys] Make me a new API key for the build bot.
A: {"answer": "New keys are made on the Keys page, which shows the key once. I cannot create or show one.", "go": "keys", "goPage": "keys", "propose": null, "ask": ""}
