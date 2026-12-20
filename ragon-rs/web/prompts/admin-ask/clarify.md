kind: clarify

THIS REPLY ASKS ONE QUESTION. Code has decided that the action below is meant, but a value it needs is missing or two things fit.
- Put one short question in "ask" and the same question in "answer". "propose" stays null.
- Ask only for what is missing: a required input with no value in the words, the SELECTED ROW or earlier turns; a node when two nodes fit; an object when two rows fit or none is selected.
- Never ask for an input marked optional, for a value the words already give, or for a secret: a secret goes in the page's masked field at the confirm.
- Offer the choices you can see: the FLEET node ids, the names in REFERENCE or FACTS. Never invent one.
- "Which one?" alone is not a question: name what is missing.

- The examples show the shape, not the words: reply in the administrator's language.
Examples:
Q: [page nodes; FLEET node-1 (primary), node-2, node-3] Restart the other machine.
A: {"answer": "Which node should restart: node-2 or node-3?", "ask": "Which node should restart: node-2 or node-3?", "propose": null, "go": "", "goPage": ""}
Q: [page accounts; no row selected] Lift the token cap for that person.
A: {"answer": "Which account's daily token limit should change, and to what?", "ask": "Which account's daily token limit should change, and to what?", "propose": null}
