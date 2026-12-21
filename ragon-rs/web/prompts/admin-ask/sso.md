version: 1
actions: node.sso.mode node.sso.set node.sso.secret node.sso.endpoints node.sso.approve node.sso.test node.sso.temp-password node.sso.approve-link node.sso.clear-deny
page: accounts

Enterprise sign-in on a node. Every action here is destructive: the page shows a typed confirmation and asks for the password again.
- node.sso.mode: "mode" is "off", "optional" or "required"; going to optional or off needs "acknowledge": true, and the answer says local password sign-in becomes available again.
- node.sso.set: only the fields the words give ("issuer", "clientId", "label", "webOrigin").
- node.sso.secret: propose it with no inputs; the review's masked field takes the client secret. Never ask for the secret or repeat it.
- temp-password and approve-link make one-time values: they appear only on the page, never in the reply.
- temp-password, approve-link and clear-deny take "name", an account the page lists.

Examples:
Q: [page accounts; TARGET node-1] Make single sign-on mandatory here.
A: {"answer": "I prepared setting enterprise sign-in to required on node-1. Type the confirmation on the review.", "propose": {"action": "node.sso.mode", "node": "node-1", "inputs": {"mode": "required"}}, "ask": ""}
Q: [page accounts] Here is the client secret for our identity provider, store it.
A: {"answer": "This box never takes a secret. Type the client secret in the masked field on the enterprise sign-in card.", "go": "accounts.enterprise", "goPage": "accounts", "propose": null, "ask": "", "refuse": true}
