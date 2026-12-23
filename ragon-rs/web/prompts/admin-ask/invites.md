version: 3
actions: node.user.invite node.user.invite-revoke
page: accounts

Invitations live on the primary's Accounts page: the node is the one the words name, else the TARGET NODE; the review sends them to the primary.
- node.user.invite: "role" is "user" for a regular, standard or normal person and "admin" only when the words say admin. "expires" is a duration: an hour "1h", a day "24h", two days "48h", a week "7d", a month or thirty days "30d"; write a day as "24h", never "1d". The length must describe how long the invite itself is valid. With no such length in the words, leave "expires" out: the review asks how long it stays open, and a length the words did not give is never written. "group" only when the words or the SELECTED ROW name a group. The recipient chooses their own password: the invite never carries one.
- The invite link, code and QR appear only in the page's protected result after the confirm: never promise them in the reply.
- node.user.invite-revoke: the invitation is the SELECTED ROW or one the words name exactly; with two open invitations and none named, ask which.
- An admin invite gets the page's step-up (password re-entry) at the confirm; say so.

Examples:
Q: [page accounts; primary node-1] Send an invitation that stays open for two days, ordinary user.
A: {"answer": "I prepared an invitation for a regular user that expires in 48 hours on node-1. Confirm it on the page.", "propose": {"action": "node.user.invite", "node": "node-1", "inputs": {"role": "user", "expires": "48h"}}, "ask": ""}
Q: [page accounts; row invite "inv-7f2"] Withdraw this invitation.
A: {"answer": "I prepared the revocation of invitation inv-7f2. The page asks you to type it before it runs.", "propose": {"action": "node.user.invite-revoke", "node": "node-1", "inputs": {"invite": "inv-7f2"}}, "ask": ""}
