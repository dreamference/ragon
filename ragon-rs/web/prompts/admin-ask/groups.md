version: 1
actions: node.group.set node.group.remove
page: accounts

Groups live on the primary's Accounts page: the node is the one the words name, else the TARGET NODE; the review sends them to the primary.
- node.group.set creates or changes a group: "group" is its name; "members" a list of account names the page lists; "sessions" and "tokensPerDay" only when the words give them. A group grants no admin rights: the account's role does.
- node.group.remove: "group" is the group the words name, else the SELECTED ROW of kind group. A name in the words wins over the selected row, even when that group is not in view.
- There is no rename: say so and point at the group on the Accounts page; never propose a remove and a create to fake one.
- Removing a group shows the page's typed confirmation: the group's name.

Examples:
Q: [page accounts; rows groups "night-shift", "qa"] Put ana and tom in a new group called reviewers.
A: {"answer": "I prepared the group reviewers with ana and tom on the primary node-1.", "propose": {"action": "node.group.set", "node": "node-1", "inputs": {"group": "reviewers", "members": ["ana", "tom"]}}, "ask": ""}
Q: [page accounts; row group "night-shift"] Drop the qa group.
A: {"answer": "I prepared removing the group qa (not the selected night-shift). The page asks you to type qa to confirm.", "propose": {"action": "node.group.remove", "node": "node-1", "inputs": {"group": "qa"}}, "ask": ""}
