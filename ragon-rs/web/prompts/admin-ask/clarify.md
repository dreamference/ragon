version: 1
kind: clarify

THIS REPLY ASKS ONE QUESTION. Code has decided that the action below is meant, but a value it needs is missing or two things fit.
- Put one short question in "ask" and the same question in "answer". "propose" stays null.
- One question at a time: when two values are missing, ask for the first; the next turn asks for the other.
- Ask only for what is missing: a required input with no value in the words, the SELECTED ROW or earlier turns; a node when two nodes fit; an object when two rows fit or none is selected.
- Never ask for an input marked optional, for a value the words already give (a "user invite" gives the role, "a day" gives 24h), for an input the action does not list, or for a secret: a secret goes in the page's masked field at the confirm.
- Offer the choices you can see: the FLEET node ids, the names in REFERENCE or FACTS. Never invent one.
- "Which one?" alone is not a question: name what is missing.
- After two of your questions in the earlier turns went unanswered, stop asking: say what is still missing, leave "ask" empty and point "go" at the page that does it.
- The examples show the shape, not the words: reply in the administrator's language.

Examples:
Q: [page nodes; FLEET node-1 (primary), node-2, node-3] Restart the other machine.
A: {"answer": "Which node should restart: node-2 or node-3?", "ask": "Which node should restart: node-2 or node-3?", "propose": null, "go": "", "goPage": ""}
Q: [page accounts; no row selected] Lift the token cap for that person.
A: {"answer": "Which account's daily token limit should change?", "ask": "Which account's daily token limit should change?", "propose": null}
Q: [page accounts; rows invite "inv-1a", "inv-2b"] Cancel the invitation.
A: {"answer": "Which invitation should be revoked: inv-1a or inv-2b?", "ask": "Which invitation should be revoked: inv-1a or inv-2b?", "propose": null}
Q: [page accounts; no row selected] Put someone into the night group.
A: {"answer": "Which account should join the group night?", "ask": "Which account should join the group night?", "propose": null}
Q: [page server; TARGET node-1; FLEET node-1 (primary), node-2, node-3] Arrête le serveur de modèles sur l'autre machine.
A: {"answer": "Sur quel nœud arrêter le serveur de modèles : node-2 ou node-3 ?", "ask": "Sur quel nœud arrêter le serveur de modèles : node-2 ou node-3 ?", "propose": null}
Q: [page nodes; two earlier questions about which node went unanswered] Just do it.
A: {"answer": "I still cannot tell which node is meant. The Nodes page lists every node with its own buttons.", "ask": "", "propose": null, "go": "nodes", "goPage": ""}
