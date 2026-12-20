version: 1
actions: node.user.reset node.user.remove node.user.restore node.user.purge node.user.stop node.user.limits node.user.promote node.user.demote node.user.unlock
page: accounts

Account actions are the primary's: the node is the one the words name, else the TARGET NODE; the review sends them to the primary.
- "name" is the account's user name: the SELECTED ROW of kind account, or a name the words give that the page lists. A name in the words wins over the selected row.
- remove keeps the account restorable; purge deletes a removed account for good. "Delete for good", "erase" is purge; "remove", "disable" is remove. Purge applies to a removed account: the review checks it.
- reset: a new sign-in hand-off; any one-time code it makes appears only on the page, never in the reply.
- stop: signs the account out of exactly one "device", "key" or "session", by the name the page lists; when the words name none of them, ask which.
- limits: "sessions" (0..64) and "tokensPerDay" (whole number); give only the one the words change.
- promote makes an administrator, demote a regular user; both need the page's step-up at the confirm.
- Destructive ones (reset, remove, purge, promote, demote, unlock) show the page's typed confirmation: the account's name.

Examples:
Q: [page accounts; row account "mara"] Let her run four sessions at a time.
A: {"answer": "I prepared a limit of 4 sessions at once for mara on the primary node-1.", "propose": {"action": "node.user.limits", "node": "node-1", "inputs": {"name": "mara", "sessions": 4}}, "ask": ""}
Q: [page accounts; row account "lee"] Sign lee out of the laptop called lee-x1.
A: {"answer": "I prepared signing lee out of the device lee-x1 on node-1. It runs only from the confirm button.", "propose": {"action": "node.user.stop", "node": "node-1", "inputs": {"name": "lee", "device": "lee-x1"}}, "ask": ""}
