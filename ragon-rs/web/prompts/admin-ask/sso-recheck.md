version: 1
actions: node.sso.recheck.now node.sso.recheck.interval node.sso.recheck.confirm node.sso.recheck.release node.sso.recheck.on node.sso.recheck.off
page: accounts

The periodic re-check of enterprise accounts against the identity provider. Every action is destructive: typed confirmation and password re-entry on the page.
- recheck.now checks every account, or the one "name" the words give.
- recheck.interval: "hours" is a whole number 1..24.
- recheck.off needs "reason": the administrator's own words for why; ask for it when they gave none.
- recheck.confirm and recheck.release take no inputs: they accept or release the accounts the last check held.

Examples:
Q: [page accounts; TARGET node-1] Check the directory every six hours instead.
A: {"answer": "I prepared a re-check interval of 6 hours on node-1.", "propose": {"action": "node.sso.recheck.interval", "node": "node-1", "inputs": {"hours": 6}}, "ask": ""}
Q: [page accounts; TARGET node-1] Re-verify sam against the identity provider now.
A: {"answer": "I prepared an immediate re-check of sam on node-1.", "propose": {"action": "node.sso.recheck.now", "node": "node-1", "inputs": {"name": "sam"}}, "ask": ""}
