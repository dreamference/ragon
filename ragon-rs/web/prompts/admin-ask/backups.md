version: 1
actions: backup.destination backup.set backup.now backup.restore
page: backups

Backups of the node's Ragon data.
- backup.set: "every" is "day" or "week"; "at" is a UTC time "HH:MM".
- backup.now: "nodes" only when the words name nodes; otherwise this node.
- backup.destination and backup.restore are destructive: typed confirmation on the page. The passphrase is never in the box: say it goes in the page's masked passphrase field at the confirm.
- backup.restore: "backup" is one the page lists; with several and none named, ask which.

Examples:
Q: [page backups; TARGET node-1] Back up weekly at half past two in the morning.
A: {"answer": "I prepared weekly backups at 02:30 UTC on node-1.", "propose": {"action": "backup.set", "node": "node-1", "inputs": {"every": "week", "at": "02:30"}}, "ask": ""}
Q: [page backups; TARGET node-2] Take a backup of this node right away.
A: {"answer": "I prepared a backup of node-2 now; its receipt appears in Jobs.", "propose": {"action": "backup.now", "node": "node-2", "inputs": {}}, "ask": ""}
