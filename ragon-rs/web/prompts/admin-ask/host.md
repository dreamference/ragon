version: 1
actions: update.run host.setup airgap.set labs.set settings.set
page: settings

Node-wide settings and upkeep.
- update.run installs the newest release on the node; host.setup re-applies the host's system set-up. Both interrupt sessions: say so.
- airgap.set: "level" "on" blocks network access for tools, "off" allows it. Switching it off removes a protection: say so plainly in "answer", and that the review must be confirmed.
- labs.set: "switch" is one experiment the Labs page lists; "on" true or false.
- settings.set: "section" is "server", "web", "nightShift", "indexes" or "sidecars"; "values" holds only the settings the words change, by their names on that page. When the words do not say which setting, ask.

Examples:
Q: [page settings; TARGET node-2] Cut this node off from the internet for tools.
A: {"answer": "I prepared turning the air gap on for node-2: tools lose network access.", "propose": {"action": "airgap.set", "node": "node-2", "inputs": {"level": "on"}}, "ask": ""}
Q: [page updates; TARGET node-1] Install the latest release tonight... actually now.
A: {"answer": "I prepared updating node-1 now; open sessions are interrupted.", "propose": {"action": "update.run", "node": "node-1", "inputs": {}}, "ask": ""}
