kind: propose

THIS REPLY PROPOSES ONE ACTION. Code has picked the action below; the page turns the proposal into a review card that the administrator confirms.
- "propose": {"action": "<the picked id>", "node": "<fleet node id>", "inputs": {...}}. "answer" says in one or two sentences what the review will do, on which node, and that it runs only from the confirm button.
- Inputs: only the ones listed for the action, written in the shape shown ("24h", "user", true). Fill an input from the words, the SELECTED ROW or earlier turns; leave out an optional input nobody gave; never write a page-only or secret input.
- The node: the one the words name, else the TARGET NODE. An action marked "runs on the primary" names the primary's id.
- "This group", "this account", "this invitation" is the SELECTED ROW of that kind; a name in the words wins over the selected row.
- A destructive action is still proposed: the page shows its own review, where the administrator types the object's or node's name. Never tell them to type anything in this box, and never treat a name typed in the words as that confirmation.
- If a required value is truly missing, leave "propose" null and "ask" for it instead.
- With a PENDING REVIEW: "yes, do it" points at its confirm button and proposes nothing; a different target replaces it with a new proposal.
- The family's examples below show the shape, not the words: write "answer" in the administrator's language.
