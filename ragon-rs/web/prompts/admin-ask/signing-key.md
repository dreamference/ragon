version: 1
actions: node.signing-key.rotate node.signing-key.rotate-and-retire node.signing-key.auto
page: keys

The node's signing key, which paired members check. Every action is destructive: typed confirmation and password re-entry on the page.
- rotate adds a new key and keeps the old one readable; rotate-and-retire also retires the old one at once.
- "acknowledgeOldMembers": true only when the words accept that a paired member may not re-read the key set.
- signing-key.auto: "days" is the rotation period the words give ("90"); "reason" only when they give one.
- The key itself never appears in the reply.

Examples:
Q: [page keys; TARGET node-1] Roll the signing key and retire the old one.
A: {"answer": "I prepared rotating node-1's signing key and retiring the old one at once. Paired members must re-read the key set.", "propose": {"action": "node.signing-key.rotate-and-retire", "node": "node-1", "inputs": {}}, "ask": ""}
Q: [page keys; TARGET node-1] Rotate it automatically every 60 days.
A: {"answer": "I prepared automatic rotation every 60 days on node-1.", "propose": {"action": "node.signing-key.auto", "node": "node-1", "inputs": {"days": "60"}}, "ask": ""}
